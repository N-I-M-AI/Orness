use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use orness_core::{OrnessError, Result};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// Supported benchmark task languages in Phase 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvalLanguage {
    Python,
    Java,
    JavaScript,
    TypeScript,
    Rust,
}

impl EvalLanguage {
    /// Returns all supported benchmark languages in canonical display order.
    pub const fn all() -> [Self; 5] {
        [
            Self::Python,
            Self::Java,
            Self::JavaScript,
            Self::TypeScript,
            Self::Rust,
        ]
    }

    /// Short canonical identifier used in CLI flags and reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Java => "java",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
            Self::Rust => "rust",
        }
    }

    /// Human-readable display label.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Python => "Python",
            Self::Java => "Java",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Rust => "Rust",
        }
    }
}

impl fmt::Display for EvalLanguage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EvalLanguage {
    type Err = OrnessError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "py" | "python" | "python3" => Ok(Self::Python),
            "java" => Ok(Self::Java),
            "js" | "javascript" | "node" => Ok(Self::JavaScript),
            "ts" | "typescript" => Ok(Self::TypeScript),
            "rs" | "rust" => Ok(Self::Rust),
            other => Err(OrnessError::InvalidArgument(format!(
                "unknown language '{other}' (expected python, java, javascript, typescript, or rust)"
            ))),
        }
    }
}

/// Strategy used to execute TypeScript verification scripts on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypeScriptRunner {
    /// Node.js native type-stripping (Node 22.6+ / 24+).
    NodeNative,
    /// `tsc` compilation followed by `node`.
    TscAndNode,
    /// Unavailable on host.
    Unavailable,
}

/// Detected availability and version of a single language toolchain on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchainStatus {
    pub language: EvalLanguage,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Complete toolchain availability matrix probed before running evaluations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchainMatrix {
    pub languages: BTreeMap<EvalLanguage, ToolchainStatus>,
    pub python_binary: Option<String>,
    pub typescript_runner: TypeScriptRunner,
}

impl ToolchainMatrix {
    /// Returns whether `language` has a working local verification toolchain.
    pub fn is_available(&self, language: EvalLanguage) -> bool {
        self.languages
            .get(&language)
            .is_some_and(|status| status.available)
    }

    /// Returns a human-readable unavailability reason if `language` cannot be verified locally.
    pub fn unavailable_reason(&self, language: EvalLanguage) -> Option<String> {
        let status = self.languages.get(&language)?;
        if status.available {
            return None;
        }
        Some(
            status.note.clone().unwrap_or_else(|| {
                format!("{} toolchain not found on host", language.display_name())
            }),
        )
    }

    /// Resolves a verification command template using host-detected binaries.
    ///
    /// Supported placeholders:
    /// - `{python}` -> detected Python 3 binary (`python3` or `python`)
    /// - `{ts_run:<file>}` -> native `node <file>` or `tsc --target es2022 --module commonjs <file> && node <js>`
    pub fn resolve_command(&self, template: &str) -> Option<String> {
        let mut cmd = template.to_string();
        if cmd.contains("{python}") {
            let py = self.python_binary.as_deref()?;
            cmd = cmd.replace("{python}", py);
        }
        if let Some(start) = cmd.find("{ts_run:") {
            let rest = &cmd[start + "{ts_run:".len()..];
            let end_rel = rest.find('}')?;
            let target_file = rest[..end_rel].trim();
            let replacement = match self.typescript_runner {
                TypeScriptRunner::NodeNative => format!("node {target_file}"),
                TypeScriptRunner::TscAndNode => {
                    let js_file = target_file
                        .strip_suffix(".ts")
                        .map(|stem| format!("{stem}.js"))
                        .unwrap_or_else(|| format!("{target_file}.js"));
                    format!(
                        "tsc --target es2022 --module commonjs --esModuleInterop --skipLibCheck {target_file} && node {js_file}"
                    )
                }
                TypeScriptRunner::Unavailable => return None,
            };
            let full_placeholder = format!("{{ts_run:{target_file}}}");
            cmd = cmd.replace(&full_placeholder, &replacement);
        }
        Some(cmd)
    }
}

/// Probes host availability of Python, Java, JavaScript, TypeScript, and Rust toolchains.
///
/// Missing toolchains are reported honestly as `available = false` rather than failing or panicking.
pub async fn probe_toolchains(cancel: CancellationToken) -> ToolchainMatrix {
    let mut languages = BTreeMap::new();

    // 1. Python (prefer python3, fallback to python if version 3.x)
    let (py_status, python_binary) = probe_python(&cancel).await;
    languages.insert(EvalLanguage::Python, py_status);

    // 2. Java (requires both javac and java)
    let java_status = probe_java(&cancel).await;
    languages.insert(EvalLanguage::Java, java_status);

    // 3. JavaScript (node)
    let js_status = probe_javascript(&cancel).await;
    let node_available = js_status.available;
    let node_version = js_status.version.clone();
    languages.insert(EvalLanguage::JavaScript, js_status);

    // 4. TypeScript (Node native type stripping OR tsc + node)
    let (ts_status, typescript_runner) =
        probe_typescript(node_available, node_version.as_deref(), &cancel).await;
    languages.insert(EvalLanguage::TypeScript, ts_status);

    // 5. Rust (rustc)
    let rust_status = probe_rust(&cancel).await;
    languages.insert(EvalLanguage::Rust, rust_status);

    ToolchainMatrix {
        languages,
        python_binary,
        typescript_runner,
    }
}

async fn probe_python(cancel: &CancellationToken) -> (ToolchainStatus, Option<String>) {
    for bin in ["python3", "python"] {
        if let Some(ver) = probe_version(bin, &["--version"], cancel).await {
            if ver.to_ascii_lowercase().contains("python 3") {
                return (
                    ToolchainStatus {
                        language: EvalLanguage::Python,
                        available: true,
                        binary: Some(bin.to_string()),
                        version: Some(ver),
                        note: None,
                    },
                    Some(bin.to_string()),
                );
            }
        }
    }
    (
        ToolchainStatus {
            language: EvalLanguage::Python,
            available: false,
            binary: None,
            version: None,
            note: Some("python3 not found on PATH".to_string()),
        },
        None,
    )
}

async fn probe_java(cancel: &CancellationToken) -> ToolchainStatus {
    let javac = probe_version("javac", &["-version"], cancel).await;
    let java = probe_version("java", &["-version"], cancel).await;
    match (javac, java) {
        (Some(c), Some(_j)) => ToolchainStatus {
            language: EvalLanguage::Java,
            available: true,
            binary: Some("javac+java".to_string()),
            version: Some(c),
            note: None,
        },
        (None, Some(_)) => ToolchainStatus {
            language: EvalLanguage::Java,
            available: false,
            binary: None,
            version: None,
            note: Some("java runtime found, but javac compiler is missing".to_string()),
        },
        _ => ToolchainStatus {
            language: EvalLanguage::Java,
            available: false,
            binary: None,
            version: None,
            note: Some("javac/java JDK not found on PATH".to_string()),
        },
    }
}

async fn probe_javascript(cancel: &CancellationToken) -> ToolchainStatus {
    match probe_version("node", &["--version"], cancel).await {
        Some(ver) => ToolchainStatus {
            language: EvalLanguage::JavaScript,
            available: true,
            binary: Some("node".to_string()),
            version: Some(ver),
            note: None,
        },
        None => ToolchainStatus {
            language: EvalLanguage::JavaScript,
            available: false,
            binary: None,
            version: None,
            note: Some("node not found on PATH".to_string()),
        },
    }
}

async fn probe_typescript(
    node_available: bool,
    node_version: Option<&str>,
    cancel: &CancellationToken,
) -> (ToolchainStatus, TypeScriptRunner) {
    if node_available && probe_node_native_ts(cancel).await {
        return (
            ToolchainStatus {
                language: EvalLanguage::TypeScript,
                available: true,
                binary: Some("node (native strip-types)".to_string()),
                version: node_version.map(ToString::to_string),
                note: Some("Node.js native TypeScript execution".to_string()),
            },
            TypeScriptRunner::NodeNative,
        );
    }

    if node_available {
        if let Some(tsc_ver) = probe_version("tsc", &["--version"], cancel).await {
            return (
                ToolchainStatus {
                    language: EvalLanguage::TypeScript,
                    available: true,
                    binary: Some("tsc+node".to_string()),
                    version: Some(tsc_ver),
                    note: None,
                },
                TypeScriptRunner::TscAndNode,
            );
        }
    }

    (
        ToolchainStatus {
            language: EvalLanguage::TypeScript,
            available: false,
            binary: None,
            version: None,
            note: Some(
                "neither tsc nor Node.js with native TypeScript type-stripping is available"
                    .to_string(),
            ),
        },
        TypeScriptRunner::Unavailable,
    )
}

async fn probe_rust(cancel: &CancellationToken) -> ToolchainStatus {
    match probe_version("rustc", &["--version"], cancel).await {
        Some(ver) => ToolchainStatus {
            language: EvalLanguage::Rust,
            available: true,
            binary: Some("rustc".to_string()),
            version: Some(ver),
            note: None,
        },
        None => ToolchainStatus {
            language: EvalLanguage::Rust,
            available: false,
            binary: None,
            version: None,
            note: Some("rustc not found on PATH".to_string()),
        },
    }
}

async fn probe_node_native_ts(cancel: &CancellationToken) -> bool {
    let Ok(dir) = tempfile::tempdir() else {
        return false;
    };
    let lib_path = dir.path().join("lib.ts");
    let ts_path = dir.path().join("probe.ts");
    let lib_sample = "export function add(a: number, b: number): number { return a + b; }\n";
    let main_sample = "import { add } from \"./lib.ts\";\nif (add(1, 2) !== 3) process.exit(1);\n";
    if std::fs::write(&lib_path, lib_sample).is_err()
        || std::fs::write(&ts_path, main_sample).is_err()
    {
        return false;
    }

    let mut cmd = Command::new("node");
    cmd.arg(&ts_path);
    let fut = cmd.output();
    let res = tokio::select! {
        _ = cancel.cancelled() => return false,
        out = tokio::time::timeout(Duration::from_secs(5), fut) => out,
    };
    matches!(res, Ok(Ok(out)) if out.status.success())
}

async fn probe_version(program: &str, args: &[&str], cancel: &CancellationToken) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    let fut = cmd.output();
    let out = tokio::select! {
        _ = cancel.cancelled() => return None,
        res = tokio::time::timeout(Duration::from_secs(5), fut) => res.ok()?.ok()?,
    };
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    Some(line.to_string())
}
