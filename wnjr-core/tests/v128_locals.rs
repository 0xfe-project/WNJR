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

#[test]
fn cached_v128_local_spill_before_local_call_preserves_call_args() {
    // Reduced from ripgrep's `func 837` -> `func 551`: a `v128` local kept live
    // in a cached FP register and dirtied before a direct local call must flush
    // to its frame slot BEFORE `prepare_internal_call_args` releases live
    // register-passed arguments, otherwise `emit_store_frame_v128` borrows
    // `gp_dynamic[0]` and clobbers arg0 with the interned v128 handle.
    let mut instance = instance(
        r#"(module
          (memory (export "mem") 2)
          (data (i32.const 0)
            "\11\22\33\44\55\66\77\88\99\aa\bb\cc\dd\ee\ff\00"
            "hello")
          (func $prep (param i32 i32 i32))
          (func $write_out (param $out i32) (param $ptr i32) (param $len i32)
            (local.get $out)
            (local.get $ptr)
            (i32.store)
            (local.get $out)
            (local.get $len)
            (i32.store offset=4)
            (local.get $out)
            (i32.const 99)
            (i32.store offset=8))
          (func (export "f") (param $out i32) (param $src i32) (param $n i32) (result i32)
            (local $v v128)
            (call $prep (local.get $out) (local.get $src) (local.get $n))
            (loop $lp
              (v128.store (i32.const 256)
                (local.tee $v (v128.load (i32.const 0))))
              (v128.store (i32.const 272) (local.get $v))
              (v128.store (i32.const 288)
                (local.tee $v (v128.not (local.get $v))))
              (v128.store (i32.const 304) (local.get $v))
              (call $write_out
                (i32.load (i32.const 120))
                (i32.load (i32.const 124))
                (i32.load (i32.const 128)))
              (local.set $n (i32.sub (local.get $n) (i32.const 1)))
              (br_if $lp (local.get $n)))
            (i32.add
              (i32.load (i32.add (local.get $out) (i32.const 32)))
              (i32.load (i32.add (local.get $out) (i32.const 36))))))"#,
    );
    // Write out+32 = 544 at 120, src = 16 at 124, len = 5 at 128
    let mut mem_data = [0u8; 12];
    mem_data[0..4].copy_from_slice(&544i32.to_le_bytes());
    mem_data[4..8].copy_from_slice(&16i32.to_le_bytes());
    mem_data[8..12].copy_from_slice(&5i32.to_le_bytes());
    let mem = instance.memory_handle("mem").unwrap().unwrap();
    unsafe {
        std::ptr::copy_nonoverlapping(mem_data.as_ptr(), mem.base().add(120), 12);
    }
    assert_eq!(
        instance
            .invoke("f", &[Value::I32(512), Value::I32(128), Value::I32(2)])
            .unwrap(),
        [Value::I32(21)]
    );
}

#[test]
fn cached_v128_local_spill_before_call_indirect_preserves_table_index_and_args() {
    // When live non-cached arg expressions occupy the GP argument lanes across
    // a fixed-table `call_indirect`, `emit_save_dirty_cached_cells` can borrow
    // `indirect_temps.lane0` and clobber the dispatched table index unless
    // `lane0` stays reserved across the dirty-cache flush.
    let mut instance = instance(
        r#"(module
          (type $sig4 (func (param i32 i32 i32 i32) (result i32)))
          (memory (export "mem") 2)
          (table 2 funcref)
          (elem (i32.const 0) $wrong $right)
          (data (i32.const 0) "\01\02\03\04\05\06\07\08\09\0a\0b\0c\0d\0e\0f\10")
          (func $prep (param i32 i32))
          (func $wrong (type $sig4)
            (i32.const -999))
          (func $right (type $sig4)
            (i32.add (local.get 0)
              (i32.add (local.get 1)
                (i32.add (local.get 2) (local.get 3)))))
          (func (export "f") (param $idx i32) (param $n i32) (result i32)
            (local $v v128)
            (local $r i32)
            (call $prep (local.get $idx) (local.get $n))
            (loop $l
              (v128.store (i32.const 256)
                (local.tee $v (v128.load (i32.const 0))))
              (v128.store (i32.const 272) (local.get $v))
              (v128.store (i32.const 288)
                (local.tee $v (v128.not (local.get $v))))
              (v128.store (i32.const 304) (local.get $v))
              (local.set $r
                (call_indirect (type $sig4)
                  (i32.load (i32.const 128))
                  (i32.load (i32.const 132))
                  (i32.load (i32.const 136))
                  (i32.load (i32.const 140))
                  (local.get $idx)))
              (local.set $n (i32.sub (local.get $n) (i32.const 1)))
              (br_if $l (local.get $n)))
            (local.get $r)))"#,
    );
    let mem = instance.memory_handle("mem").unwrap().unwrap();
    for (i, val) in [110i32, 120, 130, 140].iter().enumerate() {
        unsafe {
            std::ptr::copy_nonoverlapping(
                val.to_le_bytes().as_ptr(),
                mem.base().add(128 + i * 4),
                4,
            );
        }
    }
    assert_eq!(
        instance
            .invoke("f", &[Value::I32(1), Value::I32(2)])
            .unwrap(),
        [Value::I32(500)]
    );
}

#[test]
fn bulk_memory_const_len_preserves_live_gp_regs() {
    // On arm64, `emit_stage_host_i32_fp` used to materialize a constant bulk
    // length into `abi::C_ARG2` (`x2`, which is `gp_dynamic[8]`) before the
    // host-call frame saved `x2`, clobbering any 9th live GP register value.
    let mut instance = instance(
        r#"(module
          (memory (export "mem") 1)
          (data (i32.const 0) "\01\02\03\04\05\06\07\08\09\0a\0b\0c\0d\0e\0f\10")
          (func $prep (param i32))
          (func (export "f") (param $seed i32) (result i32)
            (call $prep (local.get $seed))
            (i32.add (local.get $seed) (i32.const 1))
            (i32.add (local.get $seed) (i32.const 2))
            (i32.add (local.get $seed) (i32.const 3))
            (i32.add (local.get $seed) (i32.const 4))
            (i32.add (local.get $seed) (i32.const 5))
            (i32.add (local.get $seed) (i32.const 6))
            (i32.add (local.get $seed) (i32.const 7))
            (i32.add (local.get $seed) (i32.const 8))
            (i32.add (local.get $seed) (i32.const 9))
            (memory.copy (i32.const 64) (i32.const 0) (i32.const 16))
            (memory.fill (i32.const 128) (i32.const 90) (i32.const 16))
            (i32.add) (i32.add) (i32.add) (i32.add)
            (i32.add) (i32.add) (i32.add) (i32.add)
            (i32.add (i32.load8_u (i32.const 79)))
            (i32.add (i32.load8_u (i32.const 143)))))"#,
    );
    // seed = 1000: 9 values 1001..1009 sum to 9045, plus mem[79]=16, mem[143]=90 => 9151
    assert_eq!(
        instance.invoke("f", &[Value::I32(1000)]).unwrap(),
        [Value::I32(9151)]
    );
}
