use orness_security::redact_secrets;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use crate::theme::TuiTheme;

/// Supported syntax highlighting language families for fenced code blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeLang {
    Rust,
    Python,
    TypeScript,
    JavaScript,
    Java,
    Shell,
    Json,
    Toml,
    Sql,
    Diff,
    Generic,
}

impl CodeLang {
    /// Resolves a markdown fence info string into a known [`CodeLang`].
    pub fn parse(info: &str) -> Self {
        let token = info
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match token.as_str() {
            "rs" | "rust" => Self::Rust,
            "py" | "python" => Self::Python,
            "ts" | "tsx" | "typescript" => Self::TypeScript,
            "js" | "jsx" | "javascript" => Self::JavaScript,
            "java" => Self::Java,
            "sh" | "bash" | "zsh" | "shell" => Self::Shell,
            "json" | "jsonc" => Self::Json,
            "toml" | "ini" => Self::Toml,
            "sql" => Self::Sql,
            "diff" | "patch" => Self::Diff,
            _ => Self::Generic,
        }
    }

    /// Human-readable display badge for fenced code headers.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Java => "java",
            Self::Shell => "shell",
            Self::Json => "json",
            Self::Toml => "toml",
            Self::Sql => "sql",
            Self::Diff => "diff",
            Self::Generic => "code",
        }
    }
}

/// Renders markdown-formatted assistant text into secret-redacted, styled [`Line`]s with
/// syntax-highlighted fenced code blocks and colored unified diffs.
pub fn render_markdown_lines(input: &str, theme: TuiTheme) -> Vec<Line<'static>> {
    let redacted = redact_secrets(input);
    let mut lines = Vec::new();
    let mut in_fence = false;
    let mut fence_lang = CodeLang::Generic;

    for raw_line in redacted.lines() {
        let trimmed = raw_line.trim_start();
        if let Some(after_ticks) = trimmed.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                fence_lang = CodeLang::parse(after_ticks);
                let header = format!("┌─ {} ", fence_lang.label());
                lines.push(Line::from(Span::styled(header, theme.muted())));
            } else {
                in_fence = false;
                fence_lang = CodeLang::Generic;
                lines.push(Line::from(Span::styled("└─", theme.muted())));
            }
            continue;
        }

        if in_fence {
            if fence_lang == CodeLang::Diff {
                lines.push(render_diff_line(raw_line, "│ ", theme));
            } else {
                let mut spans = vec![Span::styled("│ ", theme.border())];
                spans.extend(highlight_code_line(raw_line, fence_lang, theme));
                lines.push(Line::from(spans));
            }
            continue;
        }

        // Heading lines (`#`, `##`, `###`)
        if trimmed.starts_with('#') {
            let hashes = trimmed.chars().take_while(|c| *c == '#').count();
            if hashes <= 6 && trimmed.chars().nth(hashes) == Some(' ') {
                let heading = trimmed.get(hashes + 1..).unwrap_or(trimmed);
                lines.push(Line::from(Span::styled(
                    heading.to_string(),
                    theme.accent(),
                )));
                continue;
            }
        }

        // Bullet list items
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let indent_len = raw_line.len().saturating_sub(trimmed.len());
            let indent = " ".repeat(indent_len);
            let mut spans = vec![Span::styled(format!("{indent}• "), theme.accent_soft())];
            spans.extend(render_inline_markdown(rest, theme));
            lines.push(Line::from(spans));
            continue;
        }

        lines.push(Line::from(render_inline_markdown(raw_line, theme)));
    }

    if in_fence {
        lines.push(Line::from(Span::styled("└─ (streaming...)", theme.muted())));
    }

    lines
}

/// Renders a unified diff string with secret redaction and emerald/coral/violet line colors.
pub fn render_diff_lines(diff: &str, prefix: &str, theme: TuiTheme) -> Vec<Line<'static>> {
    let redacted = redact_secrets(diff);
    redacted
        .lines()
        .map(|line| render_diff_line(line, prefix, theme))
        .collect()
}

/// Renders a single line from a unified diff.
pub fn render_diff_line(line: &str, prefix: &str, theme: TuiTheme) -> Line<'static> {
    let style = if line.starts_with("+++") || line.starts_with("---") {
        theme.text_bold()
    } else if line.starts_with('+') {
        theme.diff_add()
    } else if line.starts_with('-') {
        theme.diff_del()
    } else if line.starts_with("@@") {
        theme.diff_hunk()
    } else {
        theme.muted()
    };

    if prefix.is_empty() {
        Line::from(Span::styled(line.to_string(), style))
    } else {
        Line::from(vec![
            Span::styled(prefix.to_string(), theme.border()),
            Span::styled(line.to_string(), style),
        ])
    }
}

/// Highlights a single line of source code according to `lang` and `theme`.
pub fn highlight_code_line(line: &str, lang: CodeLang, theme: TuiTheme) -> Vec<Span<'static>> {
    if line.is_empty() {
        return vec![Span::styled(String::new(), theme.code_bg())];
    }

    if lang == CodeLang::Diff {
        return vec![Span::styled(
            line.to_string(),
            if line.starts_with('+') && !line.starts_with("+++") {
                theme.diff_add()
            } else if line.starts_with('-') && !line.starts_with("---") {
                theme.diff_del()
            } else if line.starts_with("@@") {
                theme.diff_hunk()
            } else {
                theme.muted()
            },
        )];
    }

    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let mut i = 0_usize;
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut plain_buf = String::new();

    let flush_plain = |buf: &mut String, out: &mut Vec<Span<'static>>| {
        if !buf.is_empty() {
            out.push(Span::styled(std::mem::take(buf), theme.text()));
        }
    };

    // TOML section headers `[section]`
    let trimmed = line.trim_start();
    if lang == CodeLang::Toml && trimmed.starts_with('[') && !trimmed.starts_with("[[") {
        return vec![Span::styled(line.to_string(), theme.syntax_attr())];
    }
    if lang == CodeLang::Toml && trimmed.starts_with("[[") {
        return vec![Span::styled(line.to_string(), theme.syntax_attr())];
    }

    while i < len {
        let ch = chars[i];

        // Line comments: `//`, `#` (for Python/Shell/Toml), `--` (for SQL)
        let is_slash_comment = ch == '/' && i + 1 < len && chars[i + 1] == '/';
        let is_hash_comment = ch == '#'
            && matches!(
                lang,
                CodeLang::Python | CodeLang::Shell | CodeLang::Toml | CodeLang::Generic
            );
        let is_sql_comment =
            ch == '-' && i + 1 < len && chars[i + 1] == '-' && lang == CodeLang::Sql;

        if is_slash_comment || is_hash_comment || is_sql_comment {
            flush_plain(&mut plain_buf, &mut spans);
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(rest, theme.syntax_comment()));
            break;
        }

        // Rust attributes `#[...]` or Python/Java decorators `@name`
        if (ch == '#' && lang == CodeLang::Rust && i + 1 < len && chars[i + 1] == '[')
            || (ch == '@'
                && matches!(
                    lang,
                    CodeLang::Python | CodeLang::Java | CodeLang::TypeScript
                ))
        {
            flush_plain(&mut plain_buf, &mut spans);
            let start = i;
            if ch == '#' {
                while i < len && chars[i] != ']' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
            } else {
                i += 1;
                while i < len && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '.')
                {
                    i += 1;
                }
            }
            let tok: String = chars[start..i].iter().collect();
            spans.push(Span::styled(tok, theme.syntax_attr()));
            continue;
        }

        // String literals (`"`, `'`, `` ` ``)
        if ch == '"'
            || ch == '\''
            || (ch == '`'
                && matches!(
                    lang,
                    CodeLang::TypeScript | CodeLang::JavaScript | CodeLang::Shell
                ))
        {
            // Avoid treating Rust lifetimes `'a` as single-quoted strings.
            let is_rust_lifetime = ch == '\''
                && lang == CodeLang::Rust
                && i + 1 < len
                && (chars[i + 1].is_alphabetic() || chars[i + 1] == '_')
                && !(i + 2 < len && chars[i + 2] == '\'');
            if is_rust_lifetime {
                flush_plain(&mut plain_buf, &mut spans);
                let start = i;
                i += 1;
                while i < len && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let tok: String = chars[start..i].iter().collect();
                spans.push(Span::styled(tok, theme.syntax_attr()));
                continue;
            }

            flush_plain(&mut plain_buf, &mut spans);
            let quote = ch;
            let start = i;
            i += 1;
            while i < len {
                if chars[i] == '\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            // Highlight JSON keys before `:` with accent/type style
            let is_json_key = lang == CodeLang::Json && {
                let mut k = i;
                while k < len && chars[k].is_whitespace() {
                    k += 1;
                }
                k < len && chars[k] == ':'
            };
            let style = if is_json_key {
                theme.syntax_type()
            } else {
                theme.syntax_string()
            };
            spans.push(Span::styled(tok, style));
            continue;
        }

        // Numeric literals
        if ch.is_ascii_digit()
            && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_'))
        {
            flush_plain(&mut plain_buf, &mut spans);
            let start = i;
            i += 1;
            while i < len
                && (chars[i].is_ascii_hexdigit()
                    || matches!(chars[i], '.' | '_' | 'x' | 'X' | 'b' | 'o' | 'e' | 'E'))
            {
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            spans.push(Span::styled(tok, theme.syntax_number()));
            continue;
        }

        // Shell variables `$VAR`
        if ch == '$' && lang == CodeLang::Shell {
            flush_plain(&mut plain_buf, &mut spans);
            let start = i;
            i += 1;
            while i < len && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '{' | '}')) {
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            spans.push(Span::styled(tok, theme.syntax_type()));
            continue;
        }

        // Identifiers, keywords, types, Rust macros (`foo!`)
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            i += 1;
            while i < len && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let mut is_macro = false;
            if lang == CodeLang::Rust && i < len && chars[i] == '!' {
                i += 1;
                is_macro = true;
            }
            let word: String = chars[start..i].iter().collect();
            if is_macro {
                flush_plain(&mut plain_buf, &mut spans);
                spans.push(Span::styled(word, theme.syntax_attr()));
            } else if is_keyword(&word, lang) {
                flush_plain(&mut plain_buf, &mut spans);
                spans.push(Span::styled(word, theme.syntax_keyword()));
            } else if is_type_name(&word, lang) {
                flush_plain(&mut plain_buf, &mut spans);
                spans.push(Span::styled(word, theme.syntax_type()));
            } else {
                plain_buf.push_str(&word);
            }
            continue;
        }

        plain_buf.push(ch);
        i += 1;
    }

    flush_plain(&mut plain_buf, &mut spans);
    if spans.is_empty() {
        spans.push(Span::styled(line.to_string(), theme.text()));
    }
    spans
}

fn render_inline_markdown(line: &str, theme: TuiTheme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let mut i = 0_usize;

    while i < len {
        // Inline code `` `...` ``
        if chars[i] == '`' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|c| *c == '`') {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), theme.text()));
                }
                let code: String = chars[i + 1..i + 1 + end_rel].iter().collect();
                spans.push(Span::styled(
                    format!("`{code}`"),
                    theme.accent_soft().add_modifier(Modifier::BOLD),
                ));
                i += end_rel + 2;
                continue;
            }
        }

        // Bold `**...**`
        if chars[i] == '*' && i + 1 < len && chars[i + 1] == '*' {
            let mut end_idx = None;
            let mut j = i + 2;
            while j + 1 < len {
                if chars[j] == '*' && chars[j + 1] == '*' {
                    end_idx = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = end_idx {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), theme.text()));
                }
                let bold_text: String = chars[i + 2..end].iter().collect();
                spans.push(Span::styled(bold_text, theme.text_bold()));
                i = end + 2;
                continue;
            }
        }

        buf.push(chars[i]);
        i += 1;
    }

    if !buf.is_empty() || spans.is_empty() {
        spans.push(Span::styled(buf, theme.text()));
    }
    spans
}

fn is_keyword(word: &str, lang: CodeLang) -> bool {
    match lang {
        CodeLang::Rust => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "Self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "true"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        CodeLang::Python => matches!(
            word,
            "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "False"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "None"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "True"
                | "try"
                | "while"
                | "with"
                | "yield"
        ),
        CodeLang::TypeScript | CodeLang::JavaScript => matches!(
            word,
            "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "interface"
                | "let"
                | "new"
                | "null"
                | "of"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "static"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "type"
                | "typeof"
                | "undefined"
                | "var"
                | "void"
                | "while"
        ),
        CodeLang::Java => matches!(
            word,
            "abstract"
                | "boolean"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "continue"
                | "default"
                | "else"
                | "enum"
                | "extends"
                | "false"
                | "final"
                | "finally"
                | "for"
                | "if"
                | "implements"
                | "import"
                | "interface"
                | "new"
                | "null"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "record"
                | "return"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "throws"
                | "true"
                | "try"
                | "void"
                | "while"
        ),
        CodeLang::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "in"
                | "function"
                | "local"
                | "export"
                | "return"
                | "exit"
                | "true"
                | "false"
        ),
        CodeLang::Json | CodeLang::Toml => matches!(word, "true" | "false" | "null"),
        CodeLang::Sql => matches!(
            word.to_ascii_uppercase().as_str(),
            "SELECT"
                | "FROM"
                | "WHERE"
                | "INSERT"
                | "INTO"
                | "VALUES"
                | "UPDATE"
                | "SET"
                | "DELETE"
                | "CREATE"
                | "TABLE"
                | "INDEX"
                | "JOIN"
                | "LEFT"
                | "INNER"
                | "ON"
                | "ORDER"
                | "BY"
                | "GROUP"
                | "LIMIT"
                | "AND"
                | "OR"
                | "NOT"
                | "NULL"
                | "AS"
                | "PRIMARY"
                | "KEY"
        ),
        CodeLang::Diff | CodeLang::Generic => matches!(
            word,
            "fn" | "def"
                | "class"
                | "struct"
                | "enum"
                | "let"
                | "const"
                | "if"
                | "else"
                | "for"
                | "while"
                | "return"
                | "true"
                | "false"
                | "null"
                | "None"
        ),
    }
}

fn is_type_name(word: &str, lang: CodeLang) -> bool {
    match lang {
        CodeLang::Rust => {
            matches!(
                word,
                "bool"
                    | "char"
                    | "str"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "f32"
                    | "f64"
                    | "String"
                    | "Vec"
                    | "Option"
                    | "Result"
                    | "Arc"
                    | "Box"
                    | "Path"
                    | "PathBuf"
            ) || word.chars().next().is_some_and(char::is_uppercase)
        }
        CodeLang::TypeScript | CodeLang::JavaScript | CodeLang::Java | CodeLang::Python => {
            matches!(
                word,
                "string"
                    | "number"
                    | "boolean"
                    | "int"
                    | "float"
                    | "dict"
                    | "list"
                    | "tuple"
                    | "Promise"
                    | "Array"
                    | "Record"
                    | "Map"
                    | "Set"
            ) || word.chars().next().is_some_and(char::is_uppercase)
        }
        _ => false,
    }
}
