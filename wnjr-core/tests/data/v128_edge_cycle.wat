(module
  (type (func (param i32 i32 i32 i32)))
  (type (func (param i32 i32 i32)))
  (type (func (param i32 i32) (result i32)))
  (memory 17)
  (global $__stack_pointer (mut i32) i32.const 1048576)
  (export "f" (func 2))
  (func $compat_error (type 0) (param i32 i32 i32 i32)
    unreachable
  )
  (func $memcpy_lt_64 (type 1) (param i32 i32 i32)
    unreachable
  )
  (func (type 2) (param i32 i32) (result i32)
    (local i32 i32 i32 i32 i32 i32 i32 v128 v128 v128 v128 v128 v128 v128 v128 v128 v128 v128 v128 v128 v128)
    global.get $__stack_pointer
    global.set $__stack_pointer
    block
      block
        block
          local.get 6
          i32.const 7
          i32.add
          local.set 3
          loop
            block
              local.get 6
              i32.const -64
              i32.ge_s
              br_if 4
            end
          end
        end
        v128.const i32x4 0x00000000 0x00000000 0x00000000 0x00000000
        local.set 11
        i32.const 1
        block
          block
            loop
              block
                local.get 8
                br_if 0
                local.get 11
                local.set 12
                local.get 6
                br_if 5
              end
              local.get 9
              local.get 11
              local.get 11
              local.get 13
              local.get 13
              local.get 14
              i8x16.shuffle 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30
              i32.const 4
              i8x16.shr_u
              i8x16.swizzle
              local.get 11
              local.get 15
              i8x16.swizzle
              v128.and
              v128.xor
              v128.or
              v128.or
              v128.any_true
              br_if 4
              local.get 12
              local.set 11
            end
            local.get 11
            local.set 12
          end
          local.get 2
          local.get 13
          v128.store offset=48
          local.get 2
          local.get 13
          v128.store offset=32
          local.get 2
          local.get 13
          v128.store offset=16
          local.get 0
          local.get 6
          local.get 1
          call $memcpy_lt_64
          local.get 10
          v128.any_true
          br_if 1
        end
        i32.const 16
        local.get 1
        local.get 6
        call $compat_error
      end
    end
    local.get 2
  )
)
