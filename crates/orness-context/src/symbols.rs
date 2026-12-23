use std::fmt;
use std::path::Path;

use orness_core::{OrnessError, Result, truncate_line_chars};
use orness_security::redact_secrets;
use serde::{Deserialize, Serialize};
use tree_sitter::{Language, Node, Parser};

const MAX_SIGNATURE_CHARS: usize = 96;

/// Source languages supported by Tree-sitter symbol extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportedLanguage {
    Rust,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Java,
}

impl SupportedLanguage {
    /// Detects a supported language from a file path's extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "mjs" | "cjs" | "jsx" => Some(Self::JavaScript),
            "java" => Some(Self::Java),
            _ => None,
        }
    }

    /// Short display label used in compact repository maps.
    pub fn short_name(&self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript => "ts",
            Self::Tsx => "tsx",
            Self::JavaScript => "js",
            Self::Java => "java",
        }
    }

    /// Loads the compiled Tree-sitter grammar for this language.
    pub fn tree_sitter_language(&self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
        }
    }
}

impl fmt::Display for SupportedLanguage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short_name())
    }
}

/// Returns all languages with built-in Tree-sitter symbol extractors.
pub fn supported_languages() -> &'static [SupportedLanguage] {
    &[
        SupportedLanguage::Rust,
        SupportedLanguage::Python,
        SupportedLanguage::TypeScript,
        SupportedLanguage::Tsx,
        SupportedLanguage::JavaScript,
        SupportedLanguage::Java,
    ]
}

/// Kind of structural symbol extracted from source code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Module,
    Struct,
    Enum,
    Trait,
    Interface,
    Class,
    Function,
    Method,
    TypeAlias,
    Constant,
}

impl SymbolKind {
    /// Short keyword label used in compact symbol maps.
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Module => "mod",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Interface => "iface",
            Self::Class => "class",
            Self::Function => "fn",
            Self::Method => "method",
            Self::TypeAlias => "type",
            Self::Constant => "const",
        }
    }
}

impl fmt::Display for SymbolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short_label())
    }
}

/// Single structural symbol extracted via Tree-sitter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeSymbol {
    pub name: String,
    pub kind: SymbolKind,
    /// 1-indexed starting line number.
    pub line: usize,
    /// 1-indexed ending line number.
    pub end_line: usize,
    /// Compact redacted single-line declaration signature.
    pub signature: String,
    /// Optional enclosing type/class/trait/module name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

impl CodeSymbol {
    /// Formats a qualified display name (`Parent::name` or `name`).
    pub fn qualified_name(&self) -> String {
        match &self.parent {
            Some(parent) if !parent.is_empty() => format!("{parent}::{}", self.name),
            _ => self.name.clone(),
        }
    }
}

/// Parses `source` with Tree-sitter for `language` and extracts up to `max_symbols` symbols.
pub fn extract_symbols(
    language: SupportedLanguage,
    source: &str,
    max_symbols: usize,
) -> Result<Vec<CodeSymbol>> {
    if source.is_empty() || max_symbols == 0 {
        return Ok(Vec::new());
    }

    let mut parser = Parser::new();
    parser
        .set_language(&language.tree_sitter_language())
        .map_err(|err| {
            OrnessError::Context(format!(
                "failed to load tree-sitter grammar for {language}: {err}"
            ))
        })?;

    let tree = parser.parse(source, None).ok_or_else(|| {
        OrnessError::Context(format!(
            "tree-sitter parser returned no syntax tree for {language}"
        ))
    })?;

    let bytes = source.as_bytes();
    let mut symbols = Vec::new();
    let root = tree.root_node();

    match language {
        SupportedLanguage::Rust => {
            walk_rust(root, bytes, None, max_symbols, &mut symbols);
        }
        SupportedLanguage::Python => {
            walk_python(root, bytes, None, max_symbols, &mut symbols);
        }
        SupportedLanguage::TypeScript | SupportedLanguage::Tsx => {
            walk_ts_js(root, bytes, None, max_symbols, &mut symbols);
        }
        SupportedLanguage::JavaScript => {
            walk_ts_js(root, bytes, None, max_symbols, &mut symbols);
        }
        SupportedLanguage::Java => {
            walk_java(root, bytes, None, max_symbols, &mut symbols);
        }
    }

    Ok(symbols)
}

fn walk_rust(
    node: Node<'_>,
    source: &[u8],
    parent: Option<&str>,
    limit: usize,
    out: &mut Vec<CodeSymbol>,
) {
    if out.len() >= limit {
        return;
    }

    let mut child_parent: Option<String> = parent.map(ToString::to_string);

    match node.kind() {
        "function_item" => {
            if let Some(name) = field_text(node, "name", source) {
                let kind = if parent.is_some() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                push_symbol(out, limit, node, source, name, kind, parent, '{');
            }
            return;
        }
        "function_signature_item" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::Method,
                    parent,
                    ';',
                );
            }
            return;
        }
        "struct_item" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::Struct,
                    parent,
                    '{',
                );
            }
            return;
        }
        "enum_item" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::Enum,
                    parent,
                    '{',
                );
            }
            return;
        }
        "trait_item" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Trait,
                    parent,
                    '{',
                );
                child_parent = Some(name);
            }
        }
        "impl_item" => {
            if let Some(ty) = field_text(node, "type", source) {
                let compact_ty = compact_type_name(&ty);
                child_parent = Some(compact_ty);
            }
        }
        "mod_item" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Module,
                    parent,
                    '{',
                );
                child_parent = Some(name);
            }
        }
        "type_item" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::TypeAlias,
                    parent,
                    ';',
                );
            }
            return;
        }
        "const_item" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::Constant,
                    parent,
                    '=',
                );
            }
            return;
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if out.len() >= limit {
            break;
        }
        walk_rust(child, source, child_parent.as_deref(), limit, out);
    }
}

fn walk_python(
    node: Node<'_>,
    source: &[u8],
    parent: Option<&str>,
    limit: usize,
    out: &mut Vec<CodeSymbol>,
) {
    if out.len() >= limit {
        return;
    }

    let mut child_parent: Option<String> = parent.map(ToString::to_string);

    match node.kind() {
        "class_definition" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Class,
                    parent,
                    ':',
                );
                child_parent = Some(name);
            }
        }
        "function_definition" => {
            if let Some(name) = field_text(node, "name", source) {
                let kind = if parent.is_some() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                push_symbol(out, limit, node, source, name, kind, parent, ':');
            }
            return;
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if out.len() >= limit {
            break;
        }
        walk_python(child, source, child_parent.as_deref(), limit, out);
    }
}

fn walk_ts_js(
    node: Node<'_>,
    source: &[u8],
    parent: Option<&str>,
    limit: usize,
    out: &mut Vec<CodeSymbol>,
) {
    if out.len() >= limit {
        return;
    }

    let mut child_parent: Option<String> = parent.map(ToString::to_string);

    match node.kind() {
        "function_declaration" | "generator_function_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::Function,
                    parent,
                    '{',
                );
            }
            return;
        }
        "class_declaration" | "abstract_class_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Class,
                    parent,
                    '{',
                );
                child_parent = Some(name);
            }
        }
        "interface_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Interface,
                    parent,
                    '{',
                );
                child_parent = Some(name);
            }
        }
        "type_alias_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::TypeAlias,
                    parent,
                    ';',
                );
            }
            return;
        }
        "enum_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::Enum,
                    parent,
                    '{',
                );
            }
            return;
        }
        "method_definition" | "method_signature" | "abstract_method_signature" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::Method,
                    parent,
                    '{',
                );
            }
            return;
        }
        "variable_declarator" => {
            if let Some(value) = node.child_by_field_name("value") {
                if matches!(
                    value.kind(),
                    "arrow_function" | "function_expression" | "function"
                ) {
                    if let Some(name) = field_text(node, "name", source) {
                        push_symbol(
                            out,
                            limit,
                            node,
                            source,
                            name,
                            SymbolKind::Function,
                            parent,
                            '{',
                        );
                        return;
                    }
                }
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if out.len() >= limit {
            break;
        }
        walk_ts_js(child, source, child_parent.as_deref(), limit, out);
    }
}

fn walk_java(
    node: Node<'_>,
    source: &[u8],
    parent: Option<&str>,
    limit: usize,
    out: &mut Vec<CodeSymbol>,
) {
    if out.len() >= limit {
        return;
    }

    let mut child_parent: Option<String> = parent.map(ToString::to_string);

    match node.kind() {
        "class_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Class,
                    parent,
                    '{',
                );
                child_parent = Some(name);
            }
        }
        "interface_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Interface,
                    parent,
                    '{',
                );
                child_parent = Some(name);
            }
        }
        "enum_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Enum,
                    parent,
                    '{',
                );
                child_parent = Some(name);
            }
        }
        "record_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name.clone(),
                    SymbolKind::Struct,
                    parent,
                    '{',
                );
                child_parent = Some(name);
            }
        }
        "method_declaration" | "constructor_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                push_symbol(
                    out,
                    limit,
                    node,
                    source,
                    name,
                    SymbolKind::Method,
                    parent,
                    '{',
                );
            }
            return;
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if out.len() >= limit {
            break;
        }
        walk_java(child, source, child_parent.as_deref(), limit, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn push_symbol(
    out: &mut Vec<CodeSymbol>,
    limit: usize,
    node: Node<'_>,
    source: &[u8],
    name: String,
    kind: SymbolKind,
    parent: Option<&str>,
    stop_char: char,
) {
    if out.len() >= limit || name.trim().is_empty() {
        return;
    }
    let start_line = node.start_position().row.saturating_add(1);
    let end_line = node.end_position().row.saturating_add(1);
    let signature = extract_signature(node, source, stop_char);
    out.push(CodeSymbol {
        name,
        kind,
        line: start_line,
        end_line,
        signature,
        parent: parent.map(ToString::to_string),
    });
}

fn field_text(node: Node<'_>, field: &str, source: &[u8]) -> Option<String> {
    let child = node.child_by_field_name(field)?;
    child
        .utf8_text(source)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn compact_type_name(raw: &str) -> String {
    let cleaned = raw
        .split('<')
        .next()
        .unwrap_or(raw)
        .trim()
        .trim_start_matches('&')
        .trim();
    truncate_line_chars(cleaned, 48)
}

fn extract_signature(node: Node<'_>, source: &[u8], stop_char: char) -> String {
    let raw = node.utf8_text(source).unwrap_or("");
    let header = if stop_char == ':' {
        raw.lines().next().unwrap_or(raw)
    } else {
        raw.split(stop_char).next().unwrap_or(raw)
    };
    let collapsed = header.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed
        .trim_end_matches(['{', ':', ';', '='])
        .trim()
        .to_string();
    let redacted = redact_secrets(&trimmed);
    truncate_line_chars(&redacted, MAX_SIGNATURE_CHARS)
}
