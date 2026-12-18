//! Shared compilation policy for every frontend and artifact consumer.
//!
//! Frontends lower their language-specific semantics into the common codegen
//! representation. JIT and AOT then consume the same pipeline; they differ
//! only in artifact publication.

/// Optimization policy owned by codegen-core.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
#[repr(u8)]
pub enum OptimizationLevel {
    /// Minimum lowering needed to produce valid machine code.
    #[default]
    O0 = 0,
    O1 = 1,
    O2 = 2,
    O3 = 3,
}

/// Calling convention attached to a common-IR call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallingConvention {
    Internal,
    Wasm,
    SystemV,
    Win64,
    Aapcs64,
}

/// Memory namespace attached to a common-IR memory operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemorySpace {
    Native,
    LinearMemory(u32),
    Stack,
}

/// Consumer-independent compilation policy.
///
/// JIT selects when to invoke a level. AOT selects the final level once.
/// Neither consumer defines a second optimization table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompileConfig {
    pub optimization: OptimizationLevel,
    pub calling_convention: CallingConvention,
    pub code_model: CodeModel,
}

impl Default for CompileConfig {
    fn default() -> Self {
        Self {
            optimization: OptimizationLevel::O0,
            calling_convention: CallingConvention::Internal,
            code_model: CodeModel::Small,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodeModel {
    Small,
    Large,
}

/// The required order of the shared backend stages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PipelineStage {
    VerifyIr,
    OptimizeSsa,
    LowerMachine,
    SelectInstructions,
    AllocateRegisters,
    PostRaOptimize,
    Emit,
}

/// Returns the canonical stage order used by JIT and AOT consumers.
pub const fn pipeline_stages() -> [PipelineStage; 7] {
    [
        PipelineStage::VerifyIr,
        PipelineStage::OptimizeSsa,
        PipelineStage::LowerMachine,
        PipelineStage::SelectInstructions,
        PipelineStage::AllocateRegisters,
        PipelineStage::PostRaOptimize,
        PipelineStage::Emit,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_is_shared_and_ordered() {
        assert_eq!(pipeline_stages().len(), 7);
        assert_eq!(pipeline_stages()[0], PipelineStage::VerifyIr);
        assert_eq!(pipeline_stages()[6], PipelineStage::Emit);
    }

    #[test]
    fn default_policy_is_safe_for_jit_and_aot() {
        let config = CompileConfig::default();
        assert_eq!(config.optimization, OptimizationLevel::O0);
        assert_eq!(config.calling_convention, CallingConvention::Internal);
    }
}
