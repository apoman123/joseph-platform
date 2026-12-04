// SPDX-License-Identifier: AGPL-3.0-only
//! Errors a script run reports back to the host.

use crate::Role;
use serde::{Deserialize, Serialize};

/// A failure that stops a script run, with a message the author can act on.
///
/// Context methods return it when a call breaks a documented rule, and role
/// methods return it to stop the run with their own reason. Python scripts
/// raise `ValueError` in the same situations.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ScriptError {
    /// The job does not fit the script, such as a role mismatch or no bars.
    #[error("invalid job: {0}")]
    InvalidJob(String),
    /// An input value breaks its declaration or is read with the wrong type.
    #[error("input `{name}`: {reason}")]
    InvalidInput {
        /// Name of the rejected input.
        name: String,
        /// What is wrong with the value.
        reason: String,
    },
    /// A plot, alert or order argument breaks its documented bounds.
    #[error("invalid output: {0}")]
    InvalidOutput(String),
    /// The script called a method its role may not use.
    #[error("{role} scripts cannot {action}")]
    RoleViolation {
        /// Role of the running script.
        role: Role,
        /// The refused action, such as "queue orders".
        action: &'static str,
    },
    /// The script's declaration is malformed.
    #[error("invalid declaration: {0}")]
    InvalidDeclaration(String),
    /// The script stopped the run with its own reason.
    #[error("{0}")]
    Failed(String),
}

impl ScriptError {
    /// Returns a [`ScriptError::Failed`] carrying the script's `message`.
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }

    /// Returns the wire category of this error.
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::InvalidJob(_) => ErrorKind::InvalidJob,
            Self::InvalidInput { .. } => ErrorKind::InvalidInput,
            Self::InvalidOutput(_) => ErrorKind::InvalidOutput,
            Self::RoleViolation { .. } => ErrorKind::RoleViolation,
            Self::InvalidDeclaration(_) => ErrorKind::InvalidDeclaration,
            Self::Failed(_) => ErrorKind::Script,
        }
    }
}

/// Category of a guest-reported error on the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The host sent a job the guest cannot run.
    InvalidJob,
    /// An input value breaks its declaration.
    InvalidInput,
    /// A plot, alert or order argument breaks its bounds.
    InvalidOutput,
    /// The script used a method outside its role.
    RoleViolation,
    /// The script's declaration is malformed.
    InvalidDeclaration,
    /// The script stopped the run with its own reason.
    Script,
    /// The host and guest disagree on the ABI or wire format.
    Abi,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that each error maps to its wire category and reads well.
    #[test]
    fn errors_name_their_kind_and_reason() {
        let error = ScriptError::RoleViolation {
            role: Role::Indicator,
            action: "queue orders",
        };
        assert_eq!(error.kind(), ErrorKind::RoleViolation);
        assert_eq!(error.to_string(), "indicator scripts cannot queue orders");
        assert_eq!(ScriptError::failed("boom").kind(), ErrorKind::Script);
        assert_eq!(
            serde_json::to_string(&ErrorKind::InvalidInput).expect("serializes"),
            "\"invalid_input\""
        );
    }
}
