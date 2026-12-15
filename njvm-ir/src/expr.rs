//! NJVM-IR v2 expressions (group B): tree-form, typed, value-producing nodes.

use crate::collections::Vec;
use alloc::boxed::Box;
use serde::{Deserialize, Serialize};

use super::op::LabelId;
use super::types::{
    BinaryOp, ConstVal, MemType, SimdBinaryOp, SimdLaneShape, SimdLoadKind, SimdShiftOp,
    SimdTernaryOp, SimdUnaryOp, Type, UnaryOp,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    Const { ty: Type, val: ConstVal },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        ty: Type,
    },
    Unary {
        op: UnaryOp,
        val: Box<Expr>,
        ty: Type,
    },
    Convert {
        from: Type,
        to: Type,
        val: Box<Expr>,
    },
    Select {
        cond: Box<Expr>,
        then_val: Box<Expr>,
        else_val: Box<Expr>,
    },
    Load {
        ty: MemType,
        ptr: Box<Expr>,
        offset: u32,
        align: u32,
    },
    LocalGet(u32),
    GlobalGet(u32),
    LocalTee { idx: u32, val: Box<Expr> },
    MemorySize,
    MemoryGrow { delta: Box<Expr> },
    Call { func_idx: u32, args: Vec<Expr> },
    CallIndirect {
        type_idx: u32,
        table_idx: u32,
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    LabelAddr(LabelId),

    // NJVM v2: SIMD128 expressions
    SimdUnary {
        op: SimdUnaryOp,
        val: Box<Expr>,
    },
    SimdBinary {
        op: SimdBinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    SimdTernary {
        op: SimdTernaryOp,
        a: Box<Expr>,
        b: Box<Expr>,
        c: Box<Expr>,
    },
    SimdShift {
        op: SimdShiftOp,
        vec: Box<Expr>,
        shift: Box<Expr>,
    },
    SimdSplat {
        shape: SimdLaneShape,
        val: Box<Expr>,
    },
    SimdExtractLane {
        shape: SimdLaneShape,
        signed: bool,
        lane: u8,
        vec: Box<Expr>,
    },
    SimdReplaceLane {
        shape: SimdLaneShape,
        lane: u8,
        vec: Box<Expr>,
        val: Box<Expr>,
    },
    SimdShuffle {
        lanes: [u8; 16],
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    SimdLoadExt {
        kind: SimdLoadKind,
        ptr: Box<Expr>,
        offset: u32,
        align: u32,
    },
    SimdLoadLane {
        width_bits: u8,
        lane: u8,
        ptr: Box<Expr>,
        vec: Box<Expr>,
        offset: u32,
        align: u32,
    },

    // NJVM v2: ExternGlobal & CallC expressions
    ExternGlobalAddr(u32),
    CallC {
        func_idx: u32,
        sig_override: Option<u32>,
        args: Vec<Expr>,
    },
    CallCIndirect {
        sig_idx: u32,
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
}

impl Expr {
    pub fn boxed(self) -> Box<Expr> {
        Box::new(self)
    }

    pub fn binary(op: BinaryOp, lhs: Expr, rhs: Expr, ty: Type) -> Expr {
        Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            ty,
        }
    }

    pub fn unary(op: UnaryOp, val: Expr, ty: Type) -> Expr {
        Expr::Unary {
            op,
            val: Box::new(val),
            ty,
        }
    }
}
