//! Stage 10 WNJR Wasm frontend tests for all shared SSA optimization passes:
//! Verifies constant folding, copy propagation, local CSE, CFG simplify / jump
//! threading, LICM, and small-leaf inlining plus counter-examples across O0-O3.

use codegen_core::OptimizationLevel::{O0, O1, O2, O3};
use wnjr_core::{Config, Engine, Instance, Value};

const PASSES_WAT: &str = r#"
(module
  ;; Leaf helper for inlining
  (func $add5 (param $x i32) (result i32)
    local.get $x
    i32.const 5
    i32.add)

  ;; Exercises fold, copy-prop (x+0, x*1, x-32 counterexample), local CSE,
  ;; constant branch fold + CFG simplify, LICM (invariant x*y inside loop), and leaf call.
  (func (export "run_all") (param $x i32) (param $y i32) (param $n i32) (result i32)
    (local $t1 i32)
    (local $acc i32)
    (local $i i32)
    ;; copy-prop identities: (x + 0) * 1
    local.get $x
    i32.const 0
    i32.add
    i32.const 1
    i32.mul
    local.set $t1

    ;; local CSE: (t1 + y) + (t1 + y)
    local.get $t1
    local.get $y
    i32.add
    local.get $t1
    local.get $y
    i32.add
    i32.add
    local.set $acc

    ;; constant branch fold + jump threading
    (if (i32.add (i32.const 2) (i32.const 3))
      (then (nop))
      (else (i32.const -999) (local.set $acc)))

    ;; loop with loop-invariant (x * y)
    (block $done
      (loop $lp
        local.get $i
        local.get $n
        i32.ge_s
        br_if $done
        local.get $acc
        local.get $x
        local.get $y
        i32.mul
        i32.add
        local.set $acc
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $lp))

    ;; call leaf helper + counterexample (sub 32)
    local.get $acc
    call $add5
    i32.const 32
    i32.sub)

  ;; Counter-example: trapping div by zero must trap at every level
  (func (export "trap_div") (param $a i32) (result i32)
    local.get $a
    i32.const 0
    i32.div_s)

  ;; Counter-example: -0.0 + +0.0 == +0.0 (bit pattern 0x0000_0000, NOT -0.0)
  (func (export "fp_signed_zero") (param $x f32) (result i32)
    local.get $x
    f32.const 0.0
    f32.add
    i32.reinterpret_f32)
)
"#;

#[test]
fn wasm_frontend_shared_passes_and_counterexamples_o0_through_o3() {
    let wasm = wat::parse_str(PASSES_WAT).expect("valid wat");
    let expected = |x: i32, y: i32, n: i32| -> i32 { 2 * (x + y) + n * (x * y) + 5 - 32 };

    for level in [O0, O1, O2, O3] {
        let engine = Engine::new(Config::new().optimization_level(level)).unwrap();
        let mut inst = Instance::new(&engine, &wasm, &[]).unwrap();

        for (x, y, n) in [(3, 4, 10), (10, -2, 5), (0, 7, 0), (100, 3, 2)] {
            let out = inst
                .invoke("run_all", &[Value::I32(x), Value::I32(y), Value::I32(n)])
                .unwrap();
            assert_eq!(
                out,
                vec![Value::I32(expected(x, y, n))],
                "WNJR Wasm mismatch at {level:?} for ({x},{y},{n})"
            );
        }

        // Counter-example: div by zero must still trap at O0..O3
        assert!(
            inst.invoke("trap_div", &[Value::I32(42)]).is_err(),
            "trap_div must trap at {level:?}"
        );

        // Counter-example: (-0.0f32 + +0.0f32) must have +0.0 bit pattern (0), not -0.0 (0x8000_0000)
        let neg_zero = f32::from_bits(0x8000_0000);
        let bits = inst
            .invoke("fp_signed_zero", &[Value::F32(neg_zero)])
            .unwrap();
        assert_eq!(
            bits,
            vec![Value::I32(0)],
            "f32 signed zero must be preserved at {level:?}"
        );
    }
}
