pub(crate) use codegen_core::middle::{frame, ssa_ir, ModuleFacts, PrepareInput, PreparedFunction};
pub(crate) mod cell {
    pub(crate) use codegen_core::middle::wasm_adapter::CellId;
}

pub(crate) fn prepare_function(
    input: PrepareInput,
    facts: ModuleFacts<'_>,
    decoded: super::wasm::semantic_ir::SemanticProgram,
) -> Result<PreparedFunction, crate::WasmError> {
    decoded.ensure_prepare_supported()?;
    Ok(codegen_core::middle::prepare_function(
        input,
        facts,
        super::wasm::sir::shared::into_shared(decoded),
    )?)
}
