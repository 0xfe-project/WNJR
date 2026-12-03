//! `v128` locals across block edges and function entry.
//!
//! Reduced from ripgrep built for wasm32-wasip1 with `+simd128`, whose
//! memchr/memrchr and utf-8 validation keep vector locals live through loops:
//!
//! - an edge that moves an i32 local also carries a `v128` local that stays in
//!   its register; asking the scalar float-width tracking about that vector
//!   failed the whole compile with "missing float-width tracking for machine
//!   reg".
//! - a register cycle of `v128` block params on an edge was broken through a
//!   scalar temp, which assumed an F32/F64 width and panicked.
//! - a `v128` local written before every read was left out of entry zero-init,
//!   but the entry block fills its cache from the frame slot anyway; the stale
//!   word there was decoded as a SIMD-registry handle and the call failed with
//!   "invalid v128 raw value".
#![cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]

use wnjr_core::{Config, Engine, Instance, Value};

fn instance(wat: &str) -> Instance {
    let wasm = wat::parse_str(wat).unwrap();
    let engine = Engine::new(Config::new()).unwrap();
    Instance::new(&engine, &wasm, &[]).unwrap()
}

#[test]
fn an_edge_carrying_a_vector_in_place_beside_a_moved_scalar_compiles() {
    // The `br_if $out` inside the loop is a non-identity edge (the i32 local
    // moves) whose `v128` argument is already in its parameter's register.
    let mut instance = instance(
        r#"(module
          (func (export "f") (param $p i32) (result i32) (local $x i32) (local $v v128)
            block $out
              local.get $p
              br_if $out
              loop $top
                block $b
                  i32.const 0
                  br_if $out
                  local.get $x
                  br_if $b
                  local.get $v
                  i8x16.bitmask
                  br_if $out
                  i32.const 0
                  br_if $b
                end
                i32.const 7
                return
              end
            end
            local.get $x))"#,
    );
    assert_eq!(
        instance.invoke("f", &[Value::I32(0)]).unwrap(),
        [Value::I32(7)]
    );
    assert_eq!(
        instance.invoke("f", &[Value::I32(1)]).unwrap(),
        [Value::I32(0)]
    );
}

#[test]
fn a_vector_local_reads_as_zero_over_a_dirty_frame() {
    // `$dirty` leaves linear-stack-looking words in the frame slots `$g` reuses
    // for its `v128` locals; `$g`'s entry block fills those locals' caches from
    // the slots before the wasm code writes them.
    let mut instance = instance(include_str!("data/v128_stale_frame_slot.wat"));
    for (ptr, len) in [(4096, 20), (4096, 10), (0, 5), (4096, 100)] {
        let result = instance
            .invoke(
                "f",
                &[
                    Value::I32(256),
                    Value::I32(ptr),
                    Value::I32(len),
                    Value::I32(90),
                ],
            )
            .unwrap();
        assert_eq!(result, [Value::I32(0)], "ptr={ptr} len={len}");
    }
}

#[test]
fn vector_params_swapped_on_an_edge_are_moved_whole() {
    // Reduced from encoding_rs `utf8_valid_up_to`: an edge whose `v128`
    // arguments form a register cycle, which the parallel move breaks through
    // a vector temp. The cycle breaker used to assume a scalar float width
    // ("FP param width" / "FP temp width").
    let mut instance = instance(include_str!("data/v128_edge_cycle.wat"));
    assert_eq!(
        instance
            .invoke("f", &[Value::I32(0), Value::I32(0)])
            .unwrap(),
        [Value::I32(0)]
    );
}
