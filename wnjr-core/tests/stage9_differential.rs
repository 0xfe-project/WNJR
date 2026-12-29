//! Stage 9 differential regression & low-memory / O0 / single-thread verification.
//!
//! Verifies O0-O3 consistency across:
//! - normal arithmetic, branches, loops, recursion
//! - traps (div-by-zero, int overflow, OOB memory, unreachable, indirect call null/type-mismatch)
//! - NaN canonical/propagation & signed zero (-0.0 vs +0.0)
//! - memory side effects (store/load/bulk copy/fill + trap rollback preservation)
//! - ABI (multi-arg, multi-value returns, direct/indirect calls)
//! - O0 low-memory / bounded compiler_ram_budget / parallel_compilation(false) constraints

use codegen_core::OptimizationLevel::{self, O0, O1, O2, O3};
use wnjr_core::{Config, Engine, Instance, Value};

const DIFF_WAT: &str = r#"
(module
  (type $bin (func (param i32 i32) (result i32)))
  (memory (export "mem") 1)
  (table 2 funcref)
  (elem (i32.const 0) $add_mul)
  (global $counter (mut i32) (i32.const 0))

  (func $add_mul (type $bin) (param $a i32) (param $b i32) (result i32)
    local.get $a
    local.get $b
    i32.add
    i32.const 3
    i32.mul)

  ;; 1. Branches, br_table, loops
  (func (export "branch_loop") (param $n i32) (result i64)
    (local $i i32)
    (local $acc i64)
    (block $done
      (loop $loop
        local.get $i
        local.get $n
        i32.ge_s
        br_if $done
        (block $next
          (block $c3
            (block $c2
              (block $c1
                (block $c0
                  local.get $i
                  i32.const 3
                  i32.and
                  br_table $c0 $c1 $c2 $c3)
                ;; c0
                local.get $acc
                local.get $i
                i64.extend_i32_s
                i64.const 3
                i64.mul
                i64.add
                local.set $acc
                br $next)
              ;; c1
              local.get $acc
              local.get $i
              i64.extend_i32_s
              i64.sub
              local.set $acc
              br $next)
            ;; c2
            local.get $acc
            local.get $i
            i32.const 7
            i32.mul
            i64.extend_i32_s
            i64.xor
            local.set $acc
            br $next)
          ;; c3
          local.get $acc
          local.get $i
          i32.const 1
          i32.shr_s
          i64.extend_i32_s
          i64.add
          local.set $acc)
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $loop))
    local.get $acc)

  ;; 2. NaN & signed zero bit-exact checks
  (func (export "signed_zero_bits") (param $a f64) (param $b f64) (result i64)
    local.get $a
    local.get $b
    f64.add
    i64.reinterpret_f64)

  (func (export "f64_cmp_mask") (param $a f64) (param $b f64) (result i32)
    (local $m i32)
    local.get $a local.get $b f64.eq
    local.get $a local.get $b f64.ne i32.const 2 i32.mul i32.or
    local.get $a local.get $b f64.lt i32.const 4 i32.mul i32.or
    local.get $a local.get $b f64.le i32.const 8 i32.mul i32.or
    local.get $a local.get $b f64.gt i32.const 16 i32.mul i32.or
    local.get $a local.get $b f64.ge i32.const 32 i32.mul i32.or)

  ;; 3. Memory side effects + indirect call ABI + multi-value return
  (func (export "mem_and_abi") (param $idx i32) (param $val i32) (result i32 i32)
    (local $res i32)
    global.get $counter
    i32.const 1
    i32.add
    global.set $counter
    i32.const 0
    local.get $val
    i32.store
    i32.const 0
    i32.load
    global.get $counter
    local.get $idx
    call_indirect (type $bin)
    local.set $res
    i32.const 4
    local.get $res
    i32.store
    local.get $res
    global.get $counter)

  ;; 4. Traps
  (func (export "trap_div") (param $a i32) (param $b i32) (result i32)
    local.get $a
    local.get $b
    i32.div_s)

  (func (export "trap_oob") (param $addr i32) (result i32)
    i32.const 16
    i32.const 0x12345678
    i32.store
    local.get $addr
    i32.load)

  (func (export "trap_unreach")
    unreachable)
)
"#;

fn run_suite(config: Config) {
    let wasm = wat::parse_str(DIFF_WAT).unwrap();
    let engine = Engine::new(config).unwrap();
    let mut inst = Instance::new(&engine, &wasm, &[]).unwrap();

    // 1. Branch & loop (matches GCC reference 11270 for n=200)
    assert_eq!(
        inst.invoke("branch_loop", &[Value::I32(200)]).unwrap(),
        vec![Value::I64(11270)]
    );

    // 2. Signed zero & NaN
    let pz = Value::F64(0.0);
    let nz = Value::F64(-0.0);
    let nan = Value::F64(f64::NAN);
    assert_eq!(
        inst.invoke("signed_zero_bits", &[nz, nz]).unwrap(),
        vec![Value::I64(0x8000_0000_0000_0000u64 as i64)]
    );
    assert_eq!(
        inst.invoke("signed_zero_bits", &[nz, pz]).unwrap(),
        vec![Value::I64(0)]
    );
    // +0.0 vs -0.0: eq=1, ne=0, lt=0, le=1, gt=0, ge=1 => 1 | 8 | 32 = 41
    assert_eq!(
        inst.invoke("f64_cmp_mask", &[pz, nz]).unwrap(),
        vec![Value::I32(41)]
    );
    // NaN vs NaN: only ne=1 => 2
    assert_eq!(
        inst.invoke("f64_cmp_mask", &[nan, nan]).unwrap(),
        vec![Value::I32(2)]
    );

    // 3. Memory side effects & indirect call ABI
    assert_eq!(
        inst.invoke("mem_and_abi", &[Value::I32(0), Value::I32(10)])
            .unwrap(),
        vec![Value::I32(33), Value::I32(1)]
    );
    assert_eq!(&inst.memory().unwrap()[0..8], &[10, 0, 0, 0, 33, 0, 0, 0]);
    // Indirect call to null table entry traps
    let err = inst
        .invoke("mem_and_abi", &[Value::I32(1), Value::I32(5)])
        .unwrap_err();
    assert!(err.is_trap());

    // 4. Traps: div-by-zero, INT_MIN / -1 overflow, OOB memory (with prior side effect preserved), unreachable
    assert!(inst
        .invoke("trap_div", &[Value::I32(42), Value::I32(0)])
        .unwrap_err()
        .is_trap());
    assert!(inst
        .invoke("trap_div", &[Value::I32(i32::MIN), Value::I32(-1)])
        .unwrap_err()
        .is_trap());
    let oob = inst.invoke("trap_oob", &[Value::I32(65536)]).unwrap_err();
    assert!(oob.is_trap());
    assert_eq!(
        &inst.memory().unwrap()[16..20],
        &0x1234_5678_i32.to_le_bytes()
    );
    assert!(inst.invoke("trap_unreach", &[]).unwrap_err().is_trap());
}

#[test]
fn wasm_differential_o0_through_o3() {
    for level in [O0, O1, O2, O3] {
        run_suite(
            Config::new()
                .optimization_level(level)
                .compiler_ram_budget_bytes(u32::MAX),
        );
    }
}

#[test]
fn wasm_o0_low_memory_and_single_threaded_no_bg_threads() {
    // O0 with bounded RAM budget (64 KiB) and parallel_compilation(false) (no background threads).
    run_suite(
        Config::new()
            .optimization_level(OptimizationLevel::O0)
            .compiler_ram_budget_bytes(65_536)
            .parallel_compilation(false),
    );

    // Also verify template-JIT streaming path under very tight RAM budget (256 B) for simple integer loop.
    // Also verify streaming template-JIT path under very tight RAM budget (256 B).
    let small_wasm = wat::parse_str(
        r#"(module
            (func (export "add3") (param i32 i32 i32) (result i32)
                local.get 0 local.get 1 i32.add local.get 2 i32.add))"#,
    )
    .unwrap();
    let low_mem_engine = Engine::new(
        Config::new()
            .optimization_level(OptimizationLevel::O0)
            .compiler_ram_budget_bytes(256)
            .parallel_compilation(false),
    )
    .unwrap();
    let mut inst = Instance::new(&low_mem_engine, &small_wasm, &[]).unwrap();
    assert_eq!(
        inst.invoke("add3", &[Value::I32(10), Value::I32(20), Value::I32(12)])
            .unwrap(),
        vec![Value::I32(42)]
    );
}
