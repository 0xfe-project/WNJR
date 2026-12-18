//! Wasm-specific stack, frame, and cache representation.
pub(crate) mod frame;
pub(crate) mod stack_op;
pub(crate) mod state;
pub(crate) use state::{WasmSsaProgram, WasmStackState};
pub(crate) use frame::{CellId, CellInfo, EntryCacheRequirement, FrameSlot, FrameSpan};
pub(crate) use stack_op::{decode_stack, StackOp};
