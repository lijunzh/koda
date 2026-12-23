//! Engine module — the protocol boundary between Koda's core and any client.
//!
//! The engine communicates exclusively through `EngineEvent` (output) and
//! `EngineCommand` (input) enums. This decoupling allows the same engine
//! to power every client: `koda-server` turns them into the client protocol.
//!
//! ## Event flow
//!
//! ```text
//! Host (koda-server)
//!   ── EngineCommand::ApprovalResponse → Engine
//!   ── EngineCommand::QueueNext → Engine  (steering text)
//!   ── EngineCommand::Interrupt → Engine
//!
//! Engine
//!   ── EngineEvent::TextDelta → Host  (streaming text)
//!   ── EngineEvent::ToolCallStart → Host  (tool invocation)
//!   ── EngineEvent::ToolCallResult → Host  (tool output)
//!   ── EngineEvent::ApprovalRequest → Host  (confirmation request)
//!   ── EngineEvent::TurnEnd → Host  (turn complete)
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
