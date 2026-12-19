use core::fmt;

/// Pure compilation backend error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodegenError {
    pub kind: CodegenErrorKind,
    pub message: &'static str,
    pub location: Option<CodegenLocation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodegenLocation {
    pub block: usize,
    pub site: &'static str,
    pub index: Option<usize>,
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
        }?;
        if let Some(location) = self.location {
            write!(f, " (block {} {}", location.block, location.site)?;
            if let Some(index) = location.index {
                write!(f, " {index}")?;
            }
            write!(f, ")")?;
        }
        Ok(())
    }
}

impl CodegenError {
    pub(crate) fn at(mut self, block: usize, site: &'static str, index: Option<usize>) -> Self {
        self.location = Some(CodegenLocation { block, site, index });
        self
    }

    #[inline]
    pub const fn message(&self) -> &'static str {
        self.message
    }

    #[cold]
    #[inline(never)]
    pub const fn malformed(message: &'static str) -> Self {
        Self {
            kind: CodegenErrorKind::Malformed,
            message,
            location: None,
        }
    }

    #[cold]
    #[inline(never)]
    pub const fn invalid(message: &'static str) -> Self {
        Self {
            kind: CodegenErrorKind::Invalid,
            message,
            location: None,
        }
    }

    #[cold]
    #[inline(never)]
    pub const fn unlinkable(message: &'static str) -> Self {
        Self {
            kind: CodegenErrorKind::Unlinkable,
            message,
            location: None,
        }
    }

    #[cold]
    #[inline(never)]
    pub const fn exhaustion(message: &'static str) -> Self {
        Self {
            kind: CodegenErrorKind::Exhaustion,
            message,
            location: None,
        }
    }

    #[cold]
    #[inline(never)]
    pub const fn trap(message: &'static str) -> Self {
        Self {
            kind: CodegenErrorKind::Trap,
            message,
            location: None,
        }
    }

    #[cold]
    #[inline(never)]
    pub const fn internal(message: &'static str) -> Self {
        Self {
            kind: CodegenErrorKind::Internal,
            message,
            location: None,
        }
    }
}

/// Internal compatibility alias while migrating legacy backend modules.
pub(crate) type WasmError = CodegenError;
