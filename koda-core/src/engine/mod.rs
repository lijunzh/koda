//! Engine module — the protocol boundary between Koda's core and any client.
//!
//! The engine communicates exclusively through `EngineEvent` (output) and
//! `EngineCommand` (input) enums. This decoupling allows the same engine
//! to power the TUI, headless mode, or a future desktop app.
//!
//! ## Event flow
//!
//! ```text
//! Client (TUI/CLI)
//!   ── EngineCommand::UserMessage → Engine
//!   ── EngineCommand::ApproveAction → Engine
//!   ── EngineCommand::Cancel → Engine
//!
//! Engine
//!   ── EngineEvent::Token → Client  (streaming text)
//!   ── EngineEvent::ToolCall → Client  (tool invocation)
//!   ── EngineEvent::ToolResult → Client  (tool output)
//!   ── EngineEvent::NeedApproval → Client  (confirmation request)
//!   ── EngineEvent::Done → Client  (turn complete)
//! ```
//!
//! The engine is a library, not a process: it does no terminal IO and speaks
//! to the outside only through these types, so any front end can drive it.

/// Event and command enums — the engine's public protocol.
pub mod event;
/// Event sink trait — how clients receive engine events.
pub mod sink;

/// Re-export all event/command types at module level.
pub use event::*;
/// Re-export sink types at module level.
pub use sink::*;
