(module
  (type (func (param i32 i32 i32 i32)))
  (type (func (param i32) (result i32)))
  (type (func (param i32 i32 i32 i32) (result i32)))
  (memory 1)
  (export "memory" (memory 0))
  (export "f" (func 2))
  (func $g (type 0) (param i32 i32 i32 i32)
    (local i32 i32 v128 i32 v128 v128 v128 v128)
    i32.const 0
    local.set 4
    block
      local.get 2
      i32.const 15
      i32.gt_u
      br_if 0
      local.get 3
      i32.const 255
      i32.and
      local.set 3
      local.get 1
      local.set 2
      block
        local.get 3
        i8x16.splat
        local.tee 6
        local.get 1
        v128.load align=1
        i8x16.bitmask
        br_if 0
        br 1
      end
      local.get 5
      i32.const -64
      i32.add
      local.set 7
      local.get 1
      local.get 1
      i32.const 15
      i32.and
      i32.sub
      i32.const 32
      i32.add
      local.set 2
      i32.const -16
      br_if 1
      local.get 2
      i32.const -16
      i32.add
      local.set 2
      local.get 5
      i32.const -16
      i32.add
      local.set 3
      local.get 6
      br 1
      local.get 2
      local.get 7
      i32.add
      local.set 2
    end
  )
  (func $dirty (type 1) (param i32) (result i32)
    (local i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
    local.get 0
    i32.const 5
    i32.add
    local.set 6
    local.get 0
    i32.const 8
    i32.add
    local.set 9
    i32.const 0
    local.get 64
    i32.add
  )
  (func (type 2) (param i32 i32 i32 i32) (result i32)
    i32.const 1042224
    call $dirty
    drop
    local.get 0
    local.get 1
    local.get 2
    local.get 3
    call $g
    local.get 0
    i32.load
    i32.const 100000
    i32.mul
    local.get 0
    i32.load offset=4
    i32.add
  )
)
