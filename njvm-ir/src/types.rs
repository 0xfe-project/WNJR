//! NJVM-IR v2 types, target layout, SIMD128 operators, and C ABI types.

use serde::{Deserialize, Serialize};

/// Byte order of a compilation target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Endian {
    Little,
}

/// Target platform identifier carried in the module header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TargetKind {
    Wasm32,
    LinuxX86_64,
    LinuxArm64,
    DarwinArm64,
    IosArm64,
}

/// Target data layout header for an NJVM-IR v2 module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TargetLayout {
    pub target: TargetKind,
    /// Pointer size in bytes: Wasm32 = 4; Native 64-bit = 8.
    pub ptr_bytes: u8,
    /// Pointer natural alignment in bytes: Wasm32 = 4; Native 64-bit = 8.
    pub ptr_align: u8,
    /// C long size in bytes: ILP32 (Wasm32) = 4; LP64 (Native) = 8.
    pub long_bytes: u8,
    pub endian: Endian,
}

impl TargetLayout {
    pub const fn wasm32() -> Self {
        TargetLayout {
            target: TargetKind::Wasm32,
            ptr_bytes: 4,
            ptr_align: 4,
            long_bytes: 4,
            endian: Endian::Little,
        }
    }

    pub const fn linux_x86_64() -> Self {
        TargetLayout {
            target: TargetKind::LinuxX86_64,
            ptr_bytes: 8,
            ptr_align: 8,
            long_bytes: 8,
            endian: Endian::Little,
        }
    }

    pub const fn linux_arm64() -> Self {
        TargetLayout {
            target: TargetKind::LinuxArm64,
            ptr_bytes: 8,
            ptr_align: 8,
            long_bytes: 8,
            endian: Endian::Little,
        }
    }

    pub const fn darwin_arm64() -> Self {
        TargetLayout {
            target: TargetKind::DarwinArm64,
            ptr_bytes: 8,
            ptr_align: 8,
            long_bytes: 8,
            endian: Endian::Little,
        }
    }

    pub const fn ios_arm64() -> Self {
        TargetLayout {
            target: TargetKind::IosArm64,
            ptr_bytes: 8,
            ptr_align: 8,
            long_bytes: 8,
            endian: Endian::Little,
        }
    }

    pub const fn is_wasm32(&self) -> bool {
        matches!(self.target, TargetKind::Wasm32)
    }

    pub const fn is_native64(&self) -> bool {
        !self.is_wasm32()
    }

    pub const fn allows_raw_syscall(&self) -> bool {
        matches!(self.target, TargetKind::LinuxX86_64 | TargetKind::LinuxArm64)
    }
}

impl Default for TargetLayout {
    fn default() -> Self {
        Self::wasm32()
    }
}

/// NJVM-IR v2 value type system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Type {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
    /// Pointer type: 32-bit on Wasm32 targets, 64-bit on Native64 targets.
    Ptr,
    /// 128-bit SIMD vector type.
    V128,
}

/// Memory access width/type for Load and Store (group B).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MemType {
    I8,
    U8,
    I16,
    U16,
    I32,
    I64,
    F32,
    F64,
    /// Target pointer-width memory access (4 bytes on Wasm32, 8 bytes on Native64).
    Ptr,
    /// 128-bit SIMD vector memory access (16 bytes).
    V128,
}

/// Binary operators (group B).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Rotl,
    Rotr,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    Min,
    Max,
    Copysign,
}

/// Unary operators (group B).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnaryOp {
    Neg,
    Not,
    Abs,
    Sqrt,
    Ceil,
    Floor,
    Trunc,
    Nearest,
    Clz,
    Ctz,
    Popcnt,
}

/// Atomic operation kind for Op::Atomic (group G).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AtomicOp {
    Load,
    Store,
    Add,
    Sub,
    And,
    Or,
    Xor,
    Xchg,
    Cmpxchg,
    Wait,
    Notify,
    Fence,
}

/// A constant literal (group H Const).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConstVal {
    I32(i32),
    I64(i64),
    /// F32 value as raw IEEE-754 bits.
    F32(u32),
    /// F64 value as raw IEEE-754 bits.
    F64(u64),
    /// 16-byte little-endian SIMD128 vector literal.
    V128([u8; 16]),
}

impl ConstVal {
    pub fn f32(v: f32) -> Self {
        ConstVal::F32(v.to_bits())
    }

    pub fn f64(v: f64) -> Self {
        ConstVal::F64(v.to_bits())
    }
}

/// Lane shape for SIMD128 operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdLaneShape {
    I8x16,
    I16x8,
    I32x4,
    I64x2,
    F32x4,
    F64x2,
}

impl SimdLaneShape {
    pub const fn lane_count(self) -> u8 {
        match self {
            SimdLaneShape::I8x16 => 16,
            SimdLaneShape::I16x8 => 8,
            SimdLaneShape::I32x4 | SimdLaneShape::F32x4 => 4,
            SimdLaneShape::I64x2 | SimdLaneShape::F64x2 => 2,
        }
    }

    pub const fn is_int(self) -> bool {
        matches!(
            self,
            SimdLaneShape::I8x16
                | SimdLaneShape::I16x8
                | SimdLaneShape::I32x4
                | SimdLaneShape::I64x2
        )
    }

    pub const fn is_float(self) -> bool {
        matches!(self, SimdLaneShape::F32x4 | SimdLaneShape::F64x2)
    }
}

/// Unary SIMD128 operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdUnaryOp {
    V128Not,
    V128AnyTrue,
    AllTrue(SimdLaneShape),
    Bitmask(SimdLaneShape),
    Abs(SimdLaneShape),
    Neg(SimdLaneShape),
    Sqrt(SimdLaneShape),
    Ceil(SimdLaneShape),
    Floor(SimdLaneShape),
    Trunc(SimdLaneShape),
    Nearest(SimdLaneShape),
    PopcntI8x16,
    ExtendLowS(SimdLaneShape),
    ExtendHighS(SimdLaneShape),
    ExtendLowU(SimdLaneShape),
    ExtendHighU(SimdLaneShape),
    TruncSatF32x4S,
    TruncSatF32x4U,
    ConvertI32x4S,
    ConvertI32x4U,
    DemoteF64x2Zero,
    PromoteLowF32x4,
}

/// Binary SIMD128 operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdBinaryOp {
    V128And,
    V128AndNot,
    V128Or,
    V128Xor,
    Add(SimdLaneShape),
    Sub(SimdLaneShape),
    Mul(SimdLaneShape),
    Div(SimdLaneShape),
    MinS(SimdLaneShape),
    MinU(SimdLaneShape),
    MaxS(SimdLaneShape),
    MaxU(SimdLaneShape),
    MinF(SimdLaneShape),
    MaxF(SimdLaneShape),
    PMin(SimdLaneShape),
    PMax(SimdLaneShape),
    AddSatS(SimdLaneShape),
    AddSatU(SimdLaneShape),
    SubSatS(SimdLaneShape),
    SubSatU(SimdLaneShape),
    Eq(SimdLaneShape),
    Ne(SimdLaneShape),
    LtS(SimdLaneShape),
    LtU(SimdLaneShape),
    LtF(SimdLaneShape),
    LeS(SimdLaneShape),
    LeU(SimdLaneShape),
    LeF(SimdLaneShape),
    GtS(SimdLaneShape),
    GtU(SimdLaneShape),
    GtF(SimdLaneShape),
    GeS(SimdLaneShape),
    GeU(SimdLaneShape),
    GeF(SimdLaneShape),
    SwizzleI8x16,
    NarrowI8x16S,
    NarrowI8x16U,
    NarrowI16x8S,
    NarrowI16x8U,
    DotI32x4I16x8S,
}

/// Ternary SIMD128 operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdTernaryOp {
    V128Bitselect,
}

/// Shift SIMD128 operators (integer lane shapes, shift operand is I32).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdShiftOp {
    Shl(SimdLaneShape),
    ShrS(SimdLaneShape),
    ShrU(SimdLaneShape),
}

/// Extending, splatting, or zero-extending SIMD128 load kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdLoadKind {
    Load8x8S,
    Load8x8U,
    Load16x4S,
    Load16x4U,
    Load32x2S,
    Load32x2U,
    Load8Splat,
    Load16Splat,
    Load32Splat,
    Load64Splat,
    Load32Zero,
    Load64Zero,
}

/// Index into Module::abi_structs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AbiStructId(pub u32);

/// Declarative C ABI parameter / return / field type for CallC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AbiType {
    Void,
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
    Ptr,
    V128,
    Struct(AbiStructId),
}

impl AbiType {
    pub const fn to_ir_type(self) -> Option<Type> {
        match self {
            AbiType::I8 => Some(Type::I8),
            AbiType::U8 => Some(Type::U8),
            AbiType::I16 => Some(Type::I16),
            AbiType::U16 => Some(Type::U16),
            AbiType::I32 => Some(Type::I32),
            AbiType::U32 => Some(Type::U32),
            AbiType::I64 => Some(Type::I64),
            AbiType::U64 => Some(Type::U64),
            AbiType::F32 => Some(Type::F32),
            AbiType::F64 => Some(Type::F64),
            AbiType::Ptr => Some(Type::Ptr),
            AbiType::V128 => Some(Type::V128),
            AbiType::Void | AbiType::Struct(_) => None,
        }
    }
}
