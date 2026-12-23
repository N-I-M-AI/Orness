use orness_context::{
    CompactionConfig, IndexConfig, RepoIndex, SelectionConfig, SupportedLanguage, SymbolKind,
    compact_conversation, extract_symbols, select_relevant_context, should_auto_compact,
};
use orness_core::{ChatMessage, ContextBudget, Role, ToolCall};
use orness_security::WorkspacePolicy;
use serde_json::json;

#[test]
fn tree_sitter_extracts_symbols_across_rust_python_ts_js_and_java()
-> Result<(), Box<dyn std::error::Error>> {
    let rust_src = r#"
pub mod auth {
    pub const API_SECRET: &str = "sk-proj-1234567890abcdefghijklmnop";
}
pub struct TokenBucket {
    pub limit: u32,
}
pub trait RateLimiter {
    fn check(&self, key: &str) -> bool;
}
impl TokenBucket {
    pub fn allow(&mut self) -> bool {
        self.limit > 0
    }
}
pub fn helper_fn(x: usize) -> usize { x + 1 }
"#;
    let rust_syms = extract_symbols(SupportedLanguage::Rust, rust_src, 32)?;
    assert!(
        rust_syms
            .iter()
            .any(|s| s.name == "auth" && s.kind == SymbolKind::Module)
    );
    assert!(
        rust_syms
            .iter()
            .any(|s| s.name == "TokenBucket" && s.kind == SymbolKind::Struct)
    );
    assert!(
        rust_syms
            .iter()
            .any(|s| s.name == "RateLimiter" && s.kind == SymbolKind::Trait)
    );
    assert!(rust_syms.iter().any(|s| s.name == "allow"
        && s.kind == SymbolKind::Method
        && s.parent.as_deref() == Some("TokenBucket")));
    assert!(
        rust_syms
            .iter()
            .any(|s| s.name == "helper_fn" && s.kind == SymbolKind::Function)
    );
    // Secret inside constant signature must never leak verbatim.
    for sym in &rust_syms {
        assert!(!sym.signature.contains("sk-proj-1234567890"));
    }

    let py_src = r#"
class InvoiceService:
    def compute_total(self, items):
        return sum(items)

def format_currency(amount: float) -> str:
    return f"${amount:.2f}"
"#;
    let py_syms = extract_symbols(SupportedLanguage::Python, py_src, 32)?;
    assert!(
        py_syms
            .iter()
            .any(|s| s.name == "InvoiceService" && s.kind == SymbolKind::Class)
    );
    assert!(py_syms.iter().any(|s| s.name == "compute_total"
        && s.kind == SymbolKind::Method
        && s.parent.as_deref() == Some("InvoiceService")));
    assert!(
        py_syms
            .iter()
            .any(|s| s.name == "format_currency" && s.kind == SymbolKind::Function)
    );

    let ts_src = r#"
export interface AuthSession {
    userId: string;
}
export type SessionId = string;
export class SessionManager {
    verifyToken(token: string): boolean { return token.length > 0; }
}
export const parseHeader = (raw: string): string => raw.trim();
export function buildSession(): AuthSession { return { userId: "1" }; }
"#;
    let ts_syms = extract_symbols(SupportedLanguage::TypeScript, ts_src, 32)?;
    assert!(
        ts_syms
            .iter()
            .any(|s| s.name == "AuthSession" && s.kind == SymbolKind::Interface)
    );
    assert!(
        ts_syms
            .iter()
            .any(|s| s.name == "SessionId" && s.kind == SymbolKind::TypeAlias)
    );
    assert!(
        ts_syms
            .iter()
            .any(|s| s.name == "SessionManager" && s.kind == SymbolKind::Class)
    );
    assert!(ts_syms.iter().any(|s| s.name == "verifyToken"
        && s.kind == SymbolKind::Method
        && s.parent.as_deref() == Some("SessionManager")));
    assert!(
        ts_syms
            .iter()
            .any(|s| s.name == "parseHeader" && s.kind == SymbolKind::Function)
    );
    assert!(
        ts_syms
            .iter()
            .any(|s| s.name == "buildSession" && s.kind == SymbolKind::Function)
    );

    let js_src = r#"
class EventBus {
    emit(name) { return name; }
}
const debounce = (fn) => fn;
function bootstrap() {}
"#;
    let js_syms = extract_symbols(SupportedLanguage::JavaScript, js_src, 32)?;
    assert!(
        js_syms
            .iter()
            .any(|s| s.name == "EventBus" && s.kind == SymbolKind::Class)
    );
    assert!(js_syms.iter().any(|s| s.name == "emit"
        && s.kind == SymbolKind::Method
        && s.parent.as_deref() == Some("EventBus")));
    assert!(
        js_syms
            .iter()
            .any(|s| s.name == "debounce" && s.kind == SymbolKind::Function)
    );
    assert!(
        js_syms
            .iter()
            .any(|s| s.name == "bootstrap" && s.kind == SymbolKind::Function)
    );

    let java_src = r#"
public interface Repository {
    void save(String id);
}
public class OrderController {
    public OrderController() {}
    public String createOrder(int qty) { return "ok"; }
}
"#;
    let java_syms = extract_symbols(SupportedLanguage::Java, java_src, 32)?;
    assert!(
        java_syms
            .iter()
            .any(|s| s.name == "Repository" && s.kind == SymbolKind::Interface)
    );
    assert!(
        java_syms
            .iter()
            .any(|s| s.name == "OrderController" && s.kind == SymbolKind::Class)
    );
    assert!(java_syms.iter().any(|s| s.name == "createOrder"
        && s.kind == SymbolKind::Method
        && s.parent.as_deref() == Some("OrderController")));

    Ok(())
}

#[test]
fn repo_index_respects_gitignore_sensitive_files_and_symlink_escapes()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    std::fs::write(outside.path().join("outside.rs"), "pub fn leaked() {}\n")?;

    // Initialize a real .git marker so `ignore` honors `.gitignore`.
    std::fs::create_dir_all(ws.path().join(".git"))?;
    std::fs::write(ws.path().join(".gitignore"), "ignored_dir/\n*.gen.rs\n")?;
    std::fs::create_dir_all(ws.path().join("ignored_dir"))?;
    std::fs::write(
        ws.path().join("ignored_dir/skip.rs"),
        "pub fn ignored_fn() {}\n",
    )?;
    std::fs::write(ws.path().join("auto.gen.rs"), "pub fn generated() {}\n")?;

    // Sensitive files that WorkspacePolicy must exclude.
    std::fs::write(
        ws.path().join(".env"),
        "API_KEY=ghp_123456789012345678901234\n",
    )?;
    std::fs::write(
        ws.path().join("server.pem"),
        "-----BEGIN PRIVATE KEY-----\n",
    )?;
    std::fs::write(ws.path().join("secrets.toml"), "token = \"abc\"\n")?;

    // Normal workspace files across languages.
    std::fs::create_dir_all(ws.path().join("src"))?;
    std::fs::write(
        ws.path().join("src/auth.rs"),
        "pub struct AuthGuard;\npub fn validate_jwt(token: &str) -> bool { !token.is_empty() }\n",
    )?;
    std::fs::write(
        ws.path().join("src/metrics.py"),
        "def record_latency(ms: int) -> None:\n    pass\n",
    )?;
    std::fs::write(ws.path().join("Cargo.toml"), "[package]\nname = \"demo\"\n")?;

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            outside.path().join("outside.rs"),
            ws.path().join("src/escape.rs"),
        )?;
    }

    let policy = WorkspacePolicy::new(ws.path())?;
    let index = RepoIndex::build(&policy, &IndexConfig::default())?;

    let paths: Vec<&str> = index.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"src/auth.rs"));
    assert!(paths.contains(&"src/metrics.py"));
    assert!(paths.contains(&"Cargo.toml"));

    assert!(!paths.iter().any(|p| p.contains("ignored_dir")));
    assert!(!paths.iter().any(|p| p.ends_with(".gen.rs")));
    assert!(!paths.iter().any(|p| p.contains(".env")));
    assert!(!paths.iter().any(|p| p.contains("server.pem")));
    assert!(!paths.iter().any(|p| p.contains("secrets.toml")));
    assert!(!paths.iter().any(|p| p.contains("escape.rs")));
    assert!(!paths.iter().any(|p| p.contains(".git")));

    assert_eq!(index.stats.parsed_files, 2);
    assert!(index.stats.total_symbols >= 3);
    Ok(())
}

#[test]
fn relevance_selector_ranks_query_matches_within_4096_repo_budget()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::create_dir_all(ws.path().join("src"))?;
    std::fs::write(
        ws.path().join("src/billing.rs"),
        "pub struct InvoiceCalculator;\nimpl InvoiceCalculator {\n    pub fn compute_tax(subtotal: u64) -> u64 { subtotal / 10 }\n}\n",
    )?;
    for idx in 0..20 {
        std::fs::write(
            ws.path().join(format!("src/module_{idx:02}.rs")),
            format!(
                "pub struct Worker{idx};\npub fn process_batch_{idx}(n: usize) -> usize {{ n + {idx} }}\n"
            ),
        )?;
    }

    let policy = WorkspacePolicy::new(ws.path())?;
    let index = RepoIndex::build(&policy, &IndexConfig::default())?;

    let budget = ContextBudget::default();
    let sel = select_relevant_context(
        &index,
        "Fix compute_tax in billing.rs",
        budget.repo_tokens,
        &SelectionConfig::default(),
        Some(&policy),
    );
    assert!(sel.estimated_tokens <= budget.repo_tokens);
    assert_eq!(
        sel.selected_files.first().map(|f| f.path.as_str()),
        Some("src/billing.rs")
    );
    assert!(sel.rendered.contains("compute_tax"));
    assert!(sel.rendered.contains("Focus snippet src/billing.rs"));

    // Verify ultra-tight budget enforcement still stays <= budget_tokens.
    let tight = select_relevant_context(
        &index,
        "Fix compute_tax in billing.rs",
        96,
        &SelectionConfig::default(),
        Some(&policy),
    );
    assert!(tight.estimated_tokens <= 96);
    assert!(tight.truncated);
    Ok(())
}

#[test]
fn compaction_preserves_system_goal_recent_turns_and_redacts_secrets()
-> Result<(), Box<dyn std::error::Error>> {
    let budget = ContextBudget {
        context_window: 1024,
        system_tokens: 128,
        user_tokens: 128,
        repo_tokens: 128,
        tool_definitions_tokens: 128,
        tool_results_tokens: 128,
        history_tokens: 128,
        response_reserve_tokens: 256,
    };
    budget.validate()?;

    let mut messages = vec![
        ChatMessage::system("System prompt rules."),
        ChatMessage::user("Earlier request with secret ghp_123456789012345678901234"),
        ChatMessage {
            role: Role::Assistant,
            content: String::new(),
            thinking: None,
            tool_calls: vec![ToolCall {
                id: Some("c1".to_string()),
                name: "edit_file".to_string(),
                arguments: json!({"path": "src/auth.rs"}),
            }],
            tool_call_id: None,
            name: None,
        },
        ChatMessage::tool(
            "edit_file",
            format!(
                "<tool_result tool=\"edit_file\" status=\"ok\">\n+++ b/src/auth.rs\n{}\n</tool_result>",
                "x".repeat(3200)
            ),
        ),
        ChatMessage::assistant("Updated src/auth.rs successfully."),
        ChatMessage::user("Active goal: verify auth tests"),
        ChatMessage::assistant("Checking auth tests now."),
    ];
    let goal_idx = 5;

    assert!(should_auto_compact(&messages, &budget, 80));

    let result = compact_conversation(&messages, &budget, goal_idx, &CompactionConfig::default())?;
    assert!(result.compacted_messages > 0);
    assert!(result.summary_injected);
    assert!(result.tokens_after <= budget.input_budget());
    assert!(result.tokens_after < result.tokens_before);

    // System prompt and active goal must be preserved verbatim.
    assert_eq!(result.messages[0].role, Role::System);
    assert_eq!(result.messages[0].content, "System prompt rules.");
    assert_eq!(
        result.messages[result.goal_idx].content,
        "Active goal: verify auth tests"
    );

    // Summary must carry key file/tool info and redact secrets.
    let summary_text = result
        .messages
        .iter()
        .find(|m| m.content.starts_with("[Compacted context summary"))
        .map(|m| m.content.as_str())
        .unwrap_or("");
    assert!(summary_text.contains("src/auth.rs"));
    assert!(summary_text.contains("edit_file"));
    assert!(!summary_text.contains("ghp_123456789012345678901234"));
    assert!(summary_text.contains("[REDACTED:github_token]"));

    // No orphaned Role::Tool message may appear right after a non-assistant message.
    for pair in result.messages.windows(2) {
        if pair[1].role == Role::Tool {
            assert_eq!(pair[0].role, Role::Assistant);
        }
    }

    // Re-compacting already compact messages is a safe no-op or remains bounded.
    messages = result.messages;
    let second = compact_conversation(
        &messages,
        &budget,
        result.goal_idx,
        &CompactionConfig::default(),
    )?;
    assert!(second.tokens_after <= budget.input_budget());
    Ok(())
}
