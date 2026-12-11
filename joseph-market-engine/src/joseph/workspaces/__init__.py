# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Terminal workspaces bounded context.

Server-side storage of each user's Terminal workspace set
(``/v1/terminal/workspaces``). The Rust Market service
(``crates/market-engine/src/api/workspaces.rs``) serves the same routes on
the same table with the same validation and messages.
"""
