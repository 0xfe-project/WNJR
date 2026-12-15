//! Pure value-type definitions for codegen_core (decoupled from Wasm parser/validator).

use core::fmt;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum AbstractHeapType {
    Func = 0x70,
    NoFunc = 0x73,
    Extern = 0x6F,
    NoExtern = 0x72,
    Exn = 0x69,
    NoExn = 0x74,
    Any = 0x6E,
    Eq = 0x6D,
    I31 = 0x6C,
    Struct = 0x6B,
    Array = 0x6A,
    None = 0x71,
}

impl TryFrom<u8> for AbstractHeapType {
    type Error = ();

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x70 => Ok(Self::Func),
            0x73 => Ok(Self::NoFunc),
            0x6F => Ok(Self::Extern),
            0x72 => Ok(Self::NoExtern),
            0x69 => Ok(Self::Exn),
            0x74 => Ok(Self::NoExn),
            0x6E => Ok(Self::Any),
            0x6D => Ok(Self::Eq),
            0x6C => Ok(Self::I31),
            0x6B => Ok(Self::Struct),
            0x6A => Ok(Self::Array),
            0x71 => Ok(Self::None),
            _ => Err(()),
        }
    }
}

impl fmt::Display for AbstractHeapType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Func => "func",
            Self::NoFunc => "nofunc",
            Self::Extern => "extern",
            Self::NoExtern => "noextern",
            Self::Exn => "exn",
            Self::NoExn => "noexn",
            Self::Any => "any",
            Self::Eq => "eq",
            Self::I31 => "i31",
            Self::Struct => "struct",
            Self::Array => "array",
            Self::None => "none",
        };
        write!(f, "{}", s)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum HeapType {
    Abstract(AbstractHeapType),
    Concrete(u32),
}

impl HeapType {
    pub fn from_index(idx: u32) -> Self {
        Self::Concrete(idx)
    }

    pub fn is_abstract(&self) -> bool {
        matches!(self, Self::Abstract(_))
    }

    pub fn is_concrete(&self) -> bool {
        matches!(self, Self::Concrete(_))
    }

    pub fn as_abstract(&self) -> Option<AbstractHeapType> {
        match self {
            Self::Abstract(aht) => Some(*aht),
            Self::Concrete(_) => None,
        }
    }

    pub fn as_concrete(&self) -> Option<u32> {
        match self {
            Self::Abstract(_) => None,
            Self::Concrete(idx) => Some(*idx),
        }
    }
}

impl fmt::Display for HeapType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Abstract(aht) => write!(f, "{}", aht),
            Self::Concrete(idx) => write!(f, "${}", idx),
        }
    }
}

impl From<AbstractHeapType> for HeapType {
    fn from(aht: AbstractHeapType) -> Self {
        Self::Abstract(aht)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct RefType {
    pub nullable: bool,
    pub heap_type: HeapType,
}

impl RefType {
    pub fn new(nullable: bool, heap_type: HeapType) -> Self {
        Self { nullable, heap_type }
    }

    pub fn nullable_abstract(heap_type: AbstractHeapType) -> Self {
        Self { nullable: true, heap_type: HeapType::Abstract(heap_type) }
    }

    pub fn non_nullable_abstract(heap_type: AbstractHeapType) -> Self {
        Self { nullable: false, heap_type: HeapType::Abstract(heap_type) }
    }

    pub fn nullable_concrete(type_idx: u32) -> Self {
        Self { nullable: true, heap_type: HeapType::Concrete(type_idx) }
    }

    pub fn non_nullable_concrete(type_idx: u32) -> Self {
        Self { nullable: false, heap_type: HeapType::Concrete(type_idx) }
    }

    pub fn funcref() -> Self { Self::nullable_abstract(AbstractHeapType::Func) }
    pub fn externref() -> Self { Self::nullable_abstract(AbstractHeapType::Extern) }
    pub fn anyref() -> Self { Self::nullable_abstract(AbstractHeapType::Any) }
    pub fn eqref() -> Self { Self::nullable_abstract(AbstractHeapType::Eq) }
    pub fn i31ref() -> Self { Self::nullable_abstract(AbstractHeapType::I31) }
    pub fn structref() -> Self { Self::nullable_abstract(AbstractHeapType::Struct) }
    pub fn arrayref() -> Self { Self::nullable_abstract(AbstractHeapType::Array) }
    pub fn exnref() -> Self { Self::nullable_abstract(AbstractHeapType::Exn) }
    pub fn nullref() -> Self { Self::nullable_abstract(AbstractHeapType::None) }
    pub fn nullfuncref() -> Self { Self::nullable_abstract(AbstractHeapType::NoFunc) }
    pub fn nullexternref() -> Self { Self::nullable_abstract(AbstractHeapType::NoExtern) }
    pub fn nullexnref() -> Self { Self::nullable_abstract(AbstractHeapType::NoExn) }

    pub fn encode_to_u64(&self) -> u64 {
        let mut encoded = if self.nullable { 1u64 } else { 0u64 };
        match self.heap_type {
            HeapType::Abstract(abstract_type) => {
                encoded |= (abstract_type as u64) << 2;
            }
            HeapType::Concrete(type_idx) => {
                encoded |= 1u64 << 1;
                encoded |= (type_idx as u64) << 2;
            }
        }
        encoded
    }

    pub fn to_non_nullable(self) -> Self {
        Self { nullable: false, ..self }
    }

    pub fn decode_from_u64(encoded: u64) -> Self {
        let nullable = (encoded & 1) != 0;
        let is_concrete = (encoded & 2) != 0;
        let heap_type = if is_concrete {
            HeapType::Concrete((encoded >> 2) as u32)
        } else {
            let discriminant = (encoded >> 2) as u8;
            let abstract_type = AbstractHeapType::try_from(discriminant)
                .expect("Invalid AbstractHeapType discriminant in encoded RefType");
            HeapType::Abstract(abstract_type)
        };
        Self::new(nullable, heap_type)
    }
}

impl fmt::Display for RefType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.nullable {
            write!(f, "(ref null {})", self.heap_type)
        } else {
            write!(f, "(ref {})", self.heap_type)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ValueType {
    I32,
    I64,
    F32,
    F64,
    V128,
    Ref(RefType),
    Unknown,
}

impl ValueType {
    pub fn funcref() -> Self { Self::Ref(RefType::funcref()) }
    pub fn externref() -> Self { Self::Ref(RefType::externref()) }
    pub fn anyref() -> Self { Self::Ref(RefType::anyref()) }
    pub fn eqref() -> Self { Self::Ref(RefType::eqref()) }
    pub fn i31ref() -> Self { Self::Ref(RefType::i31ref()) }
    pub fn structref() -> Self { Self::Ref(RefType::structref()) }
    pub fn arrayref() -> Self { Self::Ref(RefType::arrayref()) }
    pub fn exnref() -> Self { Self::Ref(RefType::exnref()) }
    pub fn ref_exn() -> Self { Self::Ref(RefType::non_nullable_abstract(AbstractHeapType::Exn)) }

    pub fn is_num(&self) -> bool {
        matches!(self, ValueType::I32 | ValueType::I64 | ValueType::F32 | ValueType::F64 | ValueType::Unknown)
    }

    #[inline]
    pub fn is_int(&self) -> bool {
        matches!(self, ValueType::I32 | ValueType::I64 | ValueType::Unknown)
    }

    #[inline]
    pub fn is_float(&self) -> bool {
        matches!(self, ValueType::F32 | ValueType::F64 | ValueType::Unknown)
    }

    #[inline]
    pub fn is_fp(&self) -> bool {
        matches!(self, ValueType::F32 | ValueType::F64 | ValueType::V128)
    }

    #[inline]
    pub fn is_ref(&self) -> bool {
        matches!(self, ValueType::Ref(_))
    }

    #[inline]
    pub fn to_non_nullable(self) -> Self {
        match self {
            ValueType::Ref(rt) => ValueType::Ref(rt.to_non_nullable()),
            other => other,
        }
    }

    #[inline]
    pub fn is_compatible_with(&self, other: &ValueType) -> bool {
        self == other || *self == ValueType::Unknown || *other == ValueType::Unknown
    }
}

impl fmt::Display for ValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueType::I32 => write!(f, "i32"),
            ValueType::I64 => write!(f, "i64"),
            ValueType::F32 => write!(f, "f32"),
            ValueType::F64 => write!(f, "f64"),
            ValueType::V128 => write!(f, "v128"),
            ValueType::Ref(rt) => write!(f, "{}", rt),
            ValueType::Unknown => write!(f, "unknown"),
        }
    }
}
