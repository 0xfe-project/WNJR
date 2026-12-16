//! Error types for the JIT runtime crate.

use core::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitError {
    pub message: &'static str,
}

impl JitError {
    #[inline]
    pub const fn new(message: &'static str) -> Self {
        Self { message }
    }

    #[inline]
    pub const fn message(&self) -> &'static str {
        self.message
    }
}

impl fmt::Display for JitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl From<&'static str> for JitError {
    #[inline]
    fn from(message: &'static str) -> Self {
        Self { message }
    }
}

impl From<codegen_core::CodegenError> for JitError {
    #[inline]
    fn from(err: codegen_core::CodegenError) -> Self {
        Self {
            message: err.message,
        }
    }
}
