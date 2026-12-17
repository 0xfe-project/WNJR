"""Run relocation-free functions on both targets (Unicorn 2)."""
import sys
import unicorn as u
from unicorn import arm64_const as a, x86_const as x

arm = sys.argv[1] == 'arm'
cpu = u.Uc(u.UC_ARCH_ARM64, u.UC_MODE_ARM) if arm else u.Uc(u.UC_ARCH_X86, u.UC_MODE_64)
base, end, sp = 0x100000, 0x180000, 0x1f0000
cpu.mem_map(base, 0x100000)
cpu.mem_write(base, sys.stdin.buffer.read())
for offset, arg, expected in [(0, 0, 30), (0, 1, 5), (0, 2, 30), (0, -1, -1),
                              (0, 3, -1), (int(sys.argv[2]), 0, 17)]:
    if arm:
        cpu.reg_write(a.UC_ARM64_REG_SP, sp)
        cpu.reg_write(a.UC_ARM64_REG_LR, end)
        cpu.reg_write(a.UC_ARM64_REG_X0, arg)
    else:
        cpu.reg_write(x.UC_X86_REG_RSP, sp-8)
        cpu.mem_write(sp-8, end.to_bytes(8, 'little'))
        cpu.reg_write(x.UC_X86_REG_RDI, arg)
    cpu.emu_start(base+offset, end, count=10000)
    assert cpu.reg_read(a.UC_ARM64_REG_PC if arm else x.UC_X86_REG_RIP) == end
    assert cpu.reg_read(a.UC_ARM64_REG_SP if arm else x.UC_X86_REG_RSP) == sp
    result = cpu.reg_read(a.UC_ARM64_REG_W0 if arm else x.UC_X86_REG_EAX)
    assert result == expected & 0xffffffff, (arg, result)
