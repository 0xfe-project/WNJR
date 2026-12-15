use core::fmt;

/// Pure compilation backend error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodegenError {
    pub kind: CodegenErrorKind,
    pub message: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodegenErrorKind {
    Malformed,
    Invalid,
    Unlinkable,
    Exhaustion,
    Trap,
    Internal,
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            CodegenErrorKind::Malformed => write!(f, "Malformed: {}", self.message),
            CodegenErrorKind::Invalid => write!(f, "Invalid: {}", self.message),
            CodegenErrorKind::Unlinkable => write!(f, "Unlinkable: {}", self.message),
            CodegenErrorKind::Exhaustion => write!(f, "Exhaustion: {}", self.message),
            CodegenErrorKind::Trap => write!(f, "Trap: {}", self.message),
            CodegenErrorKind::Internal => write!(f, "Internal error: {}", self.message),
        }
    }
}

impl CodegenError {
    #[inline]
    pub const fn message(&self) -> &'static str {
        self.message
    }

    #[cold]
    #[inline(never)]
    pub const fn malformed(message: &'static str) -> Self {
        Self { kind: CodegenErrorKind::Malformed, message }
    }

    #[cold]
    #[inline(never)]
    pub const fn invalid(message: &'static str) -> Self {
        Self { kind: CodegenErrorKind::Invalid, message }
    }

    #[cold]
    #[inline(never)]
    pub const fn unlinkable(message: &'static str) -> Self {
        Self { kind: CodegenErrorKind::Unlinkable, message }
    }

    #[cold]
    #[inline(never)]
    pub const fn exhaustion(message: &'static str) -> Self {
        Self { kind: CodegenErrorKind::Exhaustion, message }
    }

    #[cold]
    #[inline(never)]
    pub const fn trap(message: &'static str) -> Self {
        Self { kind: CodegenErrorKind::Trap, message }
    }

    #[cold]
    #[inline(never)]
    pub const fn internal(message: &'static str) -> Self {
        Self { kind: CodegenErrorKind::Internal, message }
    }
}

/// Internal compatibility alias while migrating legacy backend modules.
pub(crate) type WasmError = CodegenError;
