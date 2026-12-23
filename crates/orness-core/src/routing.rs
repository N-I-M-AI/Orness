use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{OrnessError, Result};
use crate::profile::ModelProfileRegistry;
use crate::types::ModelInfo;

/// Explicit task role used for deterministic model routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskRole {
    #[default]
    Default,
    Planning,
    Review,
    Coding,
    Fast,
}

impl TaskRole {
    /// Returns all supported routing roles in canonical display order.
    pub const fn all() -> [Self; 5] {
        [
            Self::Default,
            Self::Planning,
            Self::Review,
            Self::Coding,
            Self::Fast,
        ]
    }
}

impl fmt::Display for TaskRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::Planning => f.write_str("planning"),
            Self::Review => f.write_str("review"),
            Self::Coding => f.write_str("coding"),
            Self::Fast => f.write_str("fast"),
        }
    }
}

impl FromStr for TaskRole {
    type Err = OrnessError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "default" => Ok(Self::Default),
            "plan" | "planning" => Ok(Self::Planning),
            "review" | "code_review" => Ok(Self::Review),
            "code" | "coding" | "agent" | "repair" => Ok(Self::Coding),
            "fast" | "quick" => Ok(Self::Fast),
            other => Err(OrnessError::InvalidArgument(format!(
                "unknown routing role '{other}' (expected default, planning, review, coding, or fast)"
            ))),
        }
    }
}

/// Deterministic, explicit task-based model routing configuration (`[routing]` in TOML).
///
/// ORNESS never downloads model weights automatically; if a routed model is unavailable on the
/// active provider and an explicit `fallback` model is installed, routing switches transparently
/// and reports the decision.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoutingConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// Resolved model assignment for a specific [`TaskRole`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingDecision {
    pub role: TaskRole,
    pub requested_model: String,
    pub profile_id: String,
    pub backend_model: String,
    pub installed: bool,
    pub used_fallback: bool,
    pub reason: String,
}

impl RoutingConfig {
    /// Validates that any configured model selectors are non-empty.
    pub fn validate(&self) -> Result<()> {
        for (field, value) in [
            ("routing.default", self.default.as_deref()),
            ("routing.planning", self.planning.as_deref()),
            ("routing.review", self.review.as_deref()),
            ("routing.coding", self.coding.as_deref()),
            ("routing.fast", self.fast.as_deref()),
            ("routing.fallback", self.fallback.as_deref()),
        ] {
            if let Some(raw) = value {
                if raw.trim().is_empty() {
                    return Err(OrnessError::Config(format!("{field} must not be empty")));
                }
            }
        }
        Ok(())
    }

    /// Returns the explicit model configured for `role`, if any.
    pub fn explicit_for_role(&self, role: TaskRole) -> Option<&str> {
        match role {
            TaskRole::Default => self.default.as_deref(),
            TaskRole::Planning => self.planning.as_deref(),
            TaskRole::Review => self.review.as_deref(),
            TaskRole::Coding => self.coding.as_deref(),
            TaskRole::Fast => self.fast.as_deref(),
        }
    }

    /// Returns `true` if any role-specific or fallback model assignment is configured.
    pub fn has_custom_routes(&self) -> bool {
        self.default.is_some()
            || self.planning.is_some()
            || self.review.is_some()
            || self.coding.is_some()
            || self.fast.is_some()
            || self.fallback.is_some()
    }

    /// Resolves the target model for `role` deterministically, falling back only to an explicit
    /// `fallback` model when the primary target is absent from `installed_models`.
    pub fn resolve(
        &self,
        role: TaskRole,
        general_default: &str,
        installed_models: Option<&[ModelInfo]>,
        registry: &ModelProfileRegistry,
    ) -> RoutingDecision {
        let (primary_selector, primary_source) = match self.explicit_for_role(role) {
            Some(explicit) => (explicit, format!("routing.{role}")),
            None => match self.default.as_deref() {
                Some(def) => (def, "routing.default".to_string()),
                None => (general_default, "general.default_model".to_string()),
            },
        };

        let primary_profile = registry.resolve(primary_selector);
        let available = installed_models.unwrap_or(&[]);
        let primary_match =
            registry.match_installed_model(primary_profile, primary_selector, available);

        // If we have an authoritative non-empty provider model catalog and the primary target
        // is not installed, check the explicit fallback target.
        if let Some(models) = installed_models {
            if !models.is_empty() && !primary_match.installed {
                if let Some(fallback_selector) = self.fallback.as_deref() {
                    if !fallback_selector.eq_ignore_ascii_case(primary_selector) {
                        let fb_profile = registry.resolve(fallback_selector);
                        let fb_match =
                            registry.match_installed_model(fb_profile, fallback_selector, models);
                        if fb_match.installed {
                            return RoutingDecision {
                                role,
                                requested_model: primary_selector.to_string(),
                                profile_id: fb_profile.id.clone(),
                                backend_model: fb_match.backend_model.clone(),
                                installed: true,
                                used_fallback: true,
                                reason: format!(
                                    "{primary_source} '{}' unavailable on provider; fell back to routing.fallback '{}'",
                                    primary_selector, fb_match.backend_model
                                ),
                            };
                        }
                    }
                }
            }
        }

        let reason = if primary_match.installed {
            format!("matched via {primary_source}")
        } else if installed_models.is_some_and(|m| !m.is_empty()) {
            format!("selected via {primary_source} (not listed by provider; no installed fallback)")
        } else {
            format!("selected via {primary_source}")
        };

        RoutingDecision {
            role,
            requested_model: primary_selector.to_string(),
            profile_id: primary_profile.id.clone(),
            backend_model: primary_match.backend_model,
            installed: primary_match.installed,
            used_fallback: false,
            reason,
        }
    }

    /// Formats a human-readable summary of all configured role mappings.
    pub fn format_summary(&self, general_default: &str) -> String {
        let mut parts = Vec::new();
        for role in TaskRole::all() {
            let target = self
                .explicit_for_role(role)
                .or(self.default.as_deref())
                .unwrap_or(general_default);
            let explicit_marker = if self.explicit_for_role(role).is_some() {
                ""
            } else {
                " (inherited)"
            };
            parts.push(format!("{role}={target}{explicit_marker}"));
        }
        if let Some(fb) = &self.fallback {
            parts.push(format!("fallback={fb}"));
        } else {
            parts.push("fallback=none".to_string());
        }
        parts.join(" · ")
    }
}
