from unicorn import *
from unicorn.x86_const import *
from unicorn.arm64_const import *
import struct, re, subprocess
import sys, tempfile, pathlib

arch = sys.argv[1]
arm = arch == "aarch64"
with tempfile.TemporaryDirectory() as tmp:
    source = pathlib.Path(__file__).resolve().with_name("callees.c")
    subprocess.run(
        [
            "clang",
            "-target",
            arch + "-linux-gnu",
            "-O2",
            "-ffreestanding",
            "-fno-stack-protector",
            "-c",
            source,
            "-o",
            "c.o",
        ],
        cwd=tmp,
        check=True,
    )
    for suffix, opts in [("elf", []), ("bin", ["--oformat=binary"])]:
        subprocess.run(
            [
                "ld.lld",
                "-e",
                "scalar",
                "-Ttext=0x200000",
                "c.o",
                "-o",
                arch + "." + suffix,
                *opts,
            ],
            cwd=tmp,
            check=True,
        )
    symbols = {
        name: int(addr, 16)
        for addr, name in re.findall(
            r"(\w+) T (\w+)",
            subprocess.check_output(["nm", arch + ".elf"], cwd=tmp).decode(),
        )
    }
    u = Uc(UC_ARCH_ARM64, UC_MODE_ARM) if arm else Uc(UC_ARCH_X86, UC_MODE_64)
    u.mem_map(0x100000, 0x400000)
    base = 0x100000
    got = 0x180000
    data = 0x190000
    slots = 0x300000
    stack = 0x400000
    end = 0x150000

    def w(p, *xs):
        for x in xs:
            u.mem_write(p, struct.pack("<d" if isinstance(x, float) else "<q", x))
            p += 8

    def r(p, f="q"):
        return struct.unpack("<" + f, u.mem_read(p, 8 * len(f)))

    relocs, text = sys.stdin.buffer.read().split(b"\n\n", 1)
    b = bytearray(text)
    u.mem_write(0x200000, (pathlib.Path(tmp) / (arch + ".bin")).read_bytes())
    w(got, data)
    for line in relocs.decode().splitlines():
        i, k, name = line.split()
        i = int(i)
        t = got if name == "data" else symbols[name]
        d = t - base - i
        if not arm:
            v = d - 4
        elif "Call" in k:
            v = 0x94000000 | (d >> 2)
        elif "Adrp" in k:
            n = (t >> 12) - ((base + i) >> 12)
            v = 0x9000000B | ((n & 3) << 29) | ((n >> 2) << 5)
        else:
            continue
        b[i : i + 4] = struct.pack("<I", v)
    u.mem_write(base, bytes(b))
    # An accidental 32-bit address truncation must fault.
    p = 0x100310000
    u.mem_map(p, 0x1000)
    s = p + 16
    l = p + 64
    w(p, 42)
    w(s, 2.5, 7)
    w(l, 11, 12, 13)
    for i, x in enumerate([p, -3, 4.0, 0, s, s + 16, l, l + 32, 0, symbols["scalar"]]):
        w(slots + 16 * i, x)
    if arm:
        u.reg_write(UC_ARM64_REG_X0, slots)
        u.reg_write(UC_ARM64_REG_SP, stack)
        u.reg_write(UC_ARM64_REG_LR, end)
    else:
        u.reg_write(UC_X86_REG_RDI, slots)
        u.reg_write(UC_X86_REG_RSP, stack - 8)
        w(stack - 8, end)
    try:
        u.emu_start(base, end, count=100000)
    except UcError:
        print(hex(u.reg_read(UC_ARM64_REG_PC if arm else UC_X86_REG_RIP)))
        raise
    assert u.reg_read(UC_ARM64_REG_PC if arm else UC_X86_REG_RIP) == end
    assert u.reg_read(UC_ARM64_REG_SP if arm else UC_X86_REG_RSP) == stack
    obs = [
        r(data),
        r(slots + 48),
        r(s + 16, "dq"),
        r(l + 32, "qqq"),
        r(l, "qqq"),
        r(slots + 128, "d"),
        r(slots + 160),
    ]
    print(arch, obs)
    assert obs == [(p,), (43,), (3.5, 9), (54, 13, 12), (11, 12, 13), (48.5,), (87,)]
