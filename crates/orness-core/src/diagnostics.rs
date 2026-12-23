#[cfg(target_os = "macos")]
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::types::ProviderHealth;

/// Outcome status of a single environment or readiness check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticStatus {
    Ok,
    Warn,
    Fail,
}

/// Individual check entry emitted by `orness doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticCheck {
    pub name: String,
    pub status: DiagnosticStatus,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Safe, non-invasive host hardware summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemInfo {
    pub os: String,
    pub arch: String,
    pub cpu_cores: Option<usize>,
    pub total_memory_bytes: Option<u64>,
}

impl SystemInfo {
    /// Collects host OS, architecture, logical CPU count, and total memory without unsafe code.
    pub fn collect() -> Self {
        let cpu_cores = std::thread::available_parallelism().ok().map(|n| n.get());
        let total_memory_bytes = detect_total_memory_bytes();
        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            cpu_cores,
            total_memory_bytes,
        }
    }

    /// Total physical memory expressed in GiB, when detected.
    pub fn total_memory_gib(&self) -> Option<f64> {
        self.total_memory_bytes
            .map(|b| b as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// Readiness assessment for a single built-in model profile on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelReadiness {
    pub profile_id: String,
    pub display_name: String,
    pub default_tag: String,
    pub installed: bool,
    pub memory_fit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_hint: Option<String>,
}

/// Complete JSON-serializable report returned by `orness doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub system: SystemInfo,
    pub provider_health: ProviderHealth,
    pub checks: Vec<DiagnosticCheck>,
    pub models_readiness: Vec<ModelReadiness>,
    pub healthy: bool,
}

#[cfg(target_os = "macos")]
fn detect_total_memory_bytes() -> Option<u64> {
    let output = Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()?.trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn detect_total_memory_bytes() -> Option<u64> {
    let content = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn detect_total_memory_bytes() -> Option<u64> {
    None
}
