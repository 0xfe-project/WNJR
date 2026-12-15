//! NJVM-IR v2 operation (statement/control flow) enum, groups A-H.

use crate::collections::Vec;
use serde::{Deserialize, Serialize};

use super::expr::Expr;
use super::types::{AtomicOp, ConstVal, MemType, Type};

pub type LabelId = u32;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Catch {
    pub tag: Option<u32>,
    pub bind: Vec<u32>,
    pub body: Vec<Op>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Op {
    Label { id: LabelId, params: Vec<Type> },
    Jmp { target: LabelId },
    JmpIf { cond: Expr, target: LabelId },
    BrTable {
        index: Expr,
        targets: Vec<LabelId>,
        default: LabelId,
    },
    GotoIndirect { target: Expr },
    Store {
        ty: MemType,
        ptr: Expr,
        val: Expr,
        offset: u32,
        align: u32,
    },
    SimdStoreLane {
        width_bits: u8,
        lane: u8,
        ptr: Expr,
        vec: Expr,
        offset: u32,
        align: u32,
    },
    Block { body: Vec<Op> },
    Loop { body: Vec<Op> },
    If {
        cond: Expr,
        then_body: Vec<Op>,
        else_body: Vec<Op>,
    },
    Return { vals: Vec<Expr> },
    Unreachable,
    Switch {
        scrutinee: Expr,
        cases: Vec<(ConstVal, Vec<Op>)>,
        default: Vec<Op>,
    },
    TypeSwitch {
        scrutinee: Expr,
        cases: Vec<(Type, Vec<Op>)>,
    },
    Call { func_idx: u32, args: Vec<Expr> },
    CallIndirect {
        type_idx: u32,
        table_idx: u32,
        callee: Expr,
        args: Vec<Expr>,
    },
    CallC {
        func_idx: u32,
        sig_override: Option<u32>,
        args: Vec<Expr>,
        sret_dst: Option<Expr>,
        ret_local: Option<u32>,
    },
    CallCIndirect {
        sig_idx: u32,
        callee: Expr,
        args: Vec<Expr>,
        sret_dst: Option<Expr>,
        ret_local: Option<u32>,
    },
    TryTable { body: Vec<Op>, catches: Vec<Catch> },
    Throw { tag_idx: u32, args: Vec<Expr> },
    Setjmp { buf: Expr, dest: u32 },
    Longjmp { buf: Expr, val: Expr },
    Await { channel: Expr, fallback: Vec<Op> },
    Yield { val: Expr },
    LocalSet { idx: u32, val: Expr },
    GlobalSet { idx: u32, val: Expr },
    MemoryCopy { dest: Expr, src: Expr, len: Expr },
    MemoryFill { dest: Expr, val: Expr, len: Expr },
    MemoryInit {
        data_idx: u32,
        dest: Expr,
        src: Expr,
        len: Expr,
    },
    DataDrop { data_idx: u32 },
    MemorySize,
    MemoryGrow { delta: Expr },
    Atomic {
        op: AtomicOp,
        width: u8,
        offset: u32,
        ptr: Option<Expr>,
        val: Option<Expr>,
        replacement: Option<Expr>,
        dest: Option<u32>,
    },
    Syscall {
        nr: Expr,
        args: Vec<Expr>,
        dest: Option<u32>,
    },
    Const { ty: Type, val: ConstVal },
    Drop { val: Expr },
    Nop,
}
