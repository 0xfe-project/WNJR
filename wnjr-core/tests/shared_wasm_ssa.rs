//! Exercise the production Wasm compiler (not the streaming template emitter).
use codegen_core::OptimizationLevel::{O0, O2};
use wnjr_core::{Config, Engine, Instance, Value};

const SOURCE: &str = r#"
(module
    (type $unary (func (param i32) (result i32)))
    (type $point (struct (field i32)))
    (tag $err (param i32))
    (memory 1)
    (table 2 funcref)
    (elem (i32.const 0) $add)
    (func $add (type $unary) (param i32) (result i32)
        local.get 0 i32.const 4 i32.add)
    (func (export "flow") (param $key i32) (result i32 i64)
        (local $i i32)
        (loop $loop
            local.get $i i32.const 1 i32.add local.tee $i
            i32.const 3 i32.lt_u br_if $loop)
        (block $out (result i32)
            (block $zero
                (block $default
                    local.get $key br_table $zero $default)
                i32.const 20 br $out)
            i32.const 10)
        local.get $i i32.add i64.const 77)
    (func (export "memory_call") (param $addr i32) (param $index i32) (result i32)
        (local $result i32)
        i32.const 0 i32.const 7 i32.store
        local.get $addr i32.load
        local.get $index call_indirect (type $unary) local.set $result
        i32.const 0 i32.const 99 i32.store local.get $result)
    (func (export "gc") (param i32) (result i32)
        local.get 0 struct.new $point struct.get $point 0)
    (func (export "eh") (param i32) (result i32)
        (block $caught (result i32)
            (try_table (catch $err $caught)
                local.get 0 throw $err)
            i32.const -1)))
"#;

#[test]
fn wasm_ssa_execution_matrix() {
    let wasm = wat::parse_str(SOURCE).unwrap();
    for level in [O0, O2] {
        let engine = Engine::new(
            Config::new()
                .optimization_level(level)
                .compiler_ram_budget_bytes(u32::MAX),
        )
        .unwrap();
        let mut instance = Instance::new(&engine, &wasm, &[]).unwrap();
        for (key, value) in [(0, 13), (1, 23), (-1, 23)] {
            assert_eq!(
                instance
                    .invoke("flow", &[Value::I32(key)])
                    .unwrap()
                    .as_slice(),
                &[Value::I32(value), Value::I64(77)],
                "{level:?}"
            );
        }
        assert_eq!(
            instance
                .invoke("memory_call", &[Value::I32(0), Value::I32(0)])
                .unwrap()
                .as_slice(),
            &[Value::I32(11)]
        );
        assert_eq!(&instance.memory().unwrap()[..4], &99_i32.to_le_bytes());
        for (addr, index) in [(65533, 0), (0, 1), (0, 2)] {
            let err = instance
                .invoke("memory_call", &[Value::I32(addr), Value::I32(index)])
                .unwrap_err();
            assert!(err.is_trap(), "{level:?}: {err}");
            if addr != 0 {
                assert_eq!(err.message(), "out of bounds memory access");
            }
            assert_eq!(&instance.memory().unwrap()[..4], &7_i32.to_le_bytes());
        }
        for name in ["gc", "eh"] {
            assert_eq!(
                instance
                    .invoke(name, &[Value::I32(-127)])
                    .unwrap()
                    .as_slice(),
                &[Value::I32(-127)],
                "{level:?} {name}"
            );
        }
    }
}

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[test]
fn wasm_ssa_simd() {
    let wasm = wat::parse_str(
        r#"(module
        (func (export "simd") (param i32) (result i32)
            local.get 0 i32x4.splat
            v128.const i32x4 1 2 3 4 i32x4.add
            i32x4.extract_lane 2))"#,
    )
    .unwrap();
    for level in [O0, O2] {
        let engine = Engine::new(
            Config::new()
                .optimization_level(level)
                .compiler_ram_budget_bytes(u32::MAX),
        )
        .unwrap();
        let mut instance = Instance::new(&engine, &wasm, &[]).unwrap();
        assert_eq!(
            instance
                .invoke("simd", &[Value::I32(40)])
                .unwrap()
                .as_slice(),
            &[Value::I32(43)],
            "{level:?}"
        );
    }
}
