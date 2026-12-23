use codegen_core::CompiledArtifact;
use jit_core::{dlsym::HostProcess, LoadedArtifact};

pub fn load(artifact: &CompiledArtifact, host: &HostProcess) -> Result<LoadedArtifact, String> {
    LoadedArtifact::load(artifact, host)
}
