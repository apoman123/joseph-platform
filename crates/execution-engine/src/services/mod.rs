// SPDX-License-Identifier: MIT
//! Application services the core leaves to the binary: accounts,
//! deployments and strategy signal intake.

pub mod accounts;
pub mod deployments;
pub mod intake;

pub use accounts::{AccountDeps, AccountService};
pub use deployments::DeploymentService;
pub use intake::SignalIntake;
