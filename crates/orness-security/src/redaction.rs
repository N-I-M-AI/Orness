use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug)]
struct RedactionRule {
    regex: Regex,
    replacement: &'static str,
    skip_if_redacted: bool,
}

static DEFAULT_RULES: OnceLock<Vec<RedactionRule>> = OnceLock::new();

fn compile_default_rules() -> Vec<RedactionRule> {
    let specs: &[(&str, &str, bool)] = &[
        // 1. PEM private keys (multiline)
        (
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            "[REDACTED:private_key]",
            false,
        ),
        // 2. AWS access key IDs
        (
            r"\b(?:AKIA|ASIA|AIDA|AROA|AIPA|ANPA|ANVA)[0-9A-Z]{16}\b",
            "[REDACTED:aws_access_key]",
            false,
        ),
        // 3. AWS secret access key assignments
        (
            r#"(?i)(aws_secret_access_key\s*[:=]\s*['"]?)([A-Za-z0-9/+=]{20,})(['"]?)"#,
            "${1}[REDACTED:aws_secret_key]${3}",
            true,
        ),
        // 4. GitHub tokens (classic + fine-grained)
        (
            r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b",
            "[REDACTED:github_token]",
            false,
        ),
        // 5. Platform API keys (OpenAI/Anthropic style, Hugging Face, Slack, Google)
        (
            r"\bsk-(?:proj-|ant-api\d*-|live-|test-)?[A-Za-z0-9_-]{20,}\b",
            "[REDACTED:api_key]",
            false,
        ),
        (r"\bhf_[A-Za-z0-9]{20,}\b", "[REDACTED:hf_token]", false),
        (
            r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b",
            "[REDACTED:slack_token]",
            false,
        ),
        (
            r"\bAIza[0-9A-Za-z_-]{35}\b",
            "[REDACTED:google_api_key]",
            false,
        ),
        // 6. JWT tokens
        (
            r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b",
            "[REDACTED:jwt]",
            false,
        ),
        // 7. HTTP Authorization header credentials & standalone Bearer tokens
        (
            r"(?i)(authorization\s*[:=]\s*(?:bearer|basic)\s+)([A-Za-z0-9._~+/=-]{8,})",
            "${1}[REDACTED:auth_token]",
            true,
        ),
        (
            r"(?i)(bearer\s+)([A-Za-z0-9._~+/=-]{16,})",
            "${1}[REDACTED:bearer_token]",
            true,
        ),
        // 8. URL embedded credentials (https://user:pass@host)
        (
            r"(https?://[^/\s:@]+:)([^/\s@]+)(@)",
            "${1}[REDACTED:url_password]${3}",
            true,
        ),
        // 9. Generic secret/token/password/api_key assignments (>= 8 non-space chars)
        (
            r#"(?i)(\b(?:api[_-]?key|access[_-]?token|auth[_-]?token|refresh[_-]?token|client[_-]?secret|secret[_-]?key|password|passwd|secret|token)\b\s*[:=]\s*['"]?)([^\s'"`]{8,})(['"]?)"#,
            "${1}[REDACTED:secret]${3}",
            true,
        ),
    ];

    let mut rules = Vec::with_capacity(specs.len());
    for &(pattern, replacement, skip_if_redacted) in specs {
        if let Ok(regex) = Regex::new(pattern) {
            rules.push(RedactionRule {
                regex,
                replacement,
                skip_if_redacted,
            });
        }
    }
    rules
}

/// Redacts common credentials, API keys, bearer tokens, JWTs, and private keys from text.
#[derive(Debug, Clone, Default)]
pub struct SecretRedactor;

impl SecretRedactor {
    /// Creates a new default secret redactor backed by statically compiled regex patterns.
    pub fn new() -> Self {
        Self
    }

    fn rules() -> &'static [RedactionRule] {
        DEFAULT_RULES.get_or_init(compile_default_rules).as_slice()
    }

    /// Scrubs detected secrets from `input`, returning only the redacted string.
    pub fn redact(&self, input: &str) -> String {
        self.redact_with_count(input).0
    }

    /// Scrubs detected secrets from `input`, returning `(redacted_text, replacement_count)`.
    pub fn redact_with_count(&self, input: &str) -> (String, usize) {
        if input.is_empty() {
            return (String::new(), 0);
        }
        let mut current = input.to_string();
        let mut total = 0_usize;

        for rule in Self::rules() {
            let mut replaced_in_rule = 0_usize;
            let next = rule
                .regex
                .replace_all(&current, |caps: &regex::Captures<'_>| {
                    let full = caps.get(0).map(|m| m.as_str()).unwrap_or("");
                    if rule.skip_if_redacted {
                        let value_part = caps.get(2).map(|m| m.as_str()).unwrap_or(full);
                        if value_part.starts_with("[REDACTED:") || value_part.contains("[REDACTED:")
                        {
                            return full.to_string();
                        }
                    }
                    replaced_in_rule = replaced_in_rule.saturating_add(1);
                    let mut expanded = String::new();
                    caps.expand(rule.replacement, &mut expanded);
                    expanded
                })
                .into_owned();
            if replaced_in_rule > 0 {
                total = total.saturating_add(replaced_in_rule);
                current = next;
            }
        }

        (current, total)
    }

    /// Returns `true` if `input` matches any configured secret pattern.
    pub fn contains_secret(&self, input: &str) -> bool {
        self.redact_with_count(input).1 > 0
    }
}

/// Convenience helper redacting secrets using the default [`SecretRedactor`].
pub fn redact_secrets(input: &str) -> String {
    SecretRedactor::new().redact(input)
}
