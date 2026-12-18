use njvm_ir::*;
use std::time::Instant;
use tracked_alloc::vec;
use wnjr_core::{Config, Engine, Instance, Module as Wasm, Value};
fn main() {
    let mut args = std::env::args().skip(1);
    let jit = args.next().unwrap() == "J";
    #[cfg(feature = "levels")]
    let level = {
        use codegen_core::OptimizationLevel::*;
        [O0, O1, O2, O3][args.next().unwrap().parse::<usize>().unwrap()]
    };
    if jit {
        let bytes=wat::parse_str(r#"(module (func (export "calc") (param i32 i32)(result i32) local.get 0 local.get 1 i32.add local.get 0 local.get 1 i32.add i32.mul))"#).unwrap();
        let c = Config::new()
            .parallel_compilation(false)
            .compiler_ram_budget_bytes(u32::MAX);
        #[cfg(feature = "levels")]
        let c = c.optimization_level(level);
        let engine = Engine::new(c).unwrap();
        let m = Wasm::new("calc", &bytes).unwrap();
        let start = Instant::now();
        let mut i = Instance::from_module(&engine, m, &[]).unwrap();
        let ns = start.elapsed().as_nanos();
        let mut calc = |x| match i.invoke("calc", &[Value::I32(x), Value::I32(7)]).unwrap()[0] {
            Value::I32(v) => v,
            _ => panic!(),
        };
        assert_eq!(calc(9), 256);
        let t = Instant::now();
        let mut sum = 0i64;
        for x in 0..1000000 {
            sum += calc(x & 255) as i64;
        }
        let stats = wnjr_core::jit_stats_snapshot();
        assert_eq!(stats.compiles, 1);
        print!("{ns} {} {sum}", t.elapsed().as_nanos());
        print!(" {}", stats.bytes_emitted);
    } else {
        let mut m = Module::with_target_layout(TargetLayout::linux_x86_64());
        let add = || {
            Expr::binary(
                BinaryOp::Add,
                Expr::LocalGet(0),
                Expr::LocalGet(1),
                Type::I32,
            )
        };
        m.exports.push(Export {
            name: "calc".into(),
            index: 0,
            kind: ExportKind::Function,
        });
        m.functions.push(Function {
            params: vec![Type::I32, Type::I32],
            locals: vec![],
            results: vec![Type::I32],
            body: vec![
                Op::Label {
                    id: 0,
                    params: vec![],
                },
                Op::Return {
                    vals: vec![Expr::binary(BinaryOp::Mul, add(), add(), Type::I32)],
                },
            ],
        });
        let target = codegen_core::TargetSpec::linux_x86_64_native();
        let t = Instant::now();
        #[cfg(feature = "levels")]
        let o = njvm::compile_with_optimization(target, &m, level).unwrap();
        #[cfg(not(feature = "levels"))]
        let o = njvm::compile(target, &m).unwrap();
        let ns = t.elapsed().as_nanos();
        let text = &o.sections[0].bytes;
        std::fs::write("calc.bin", text).unwrap();
        print!("{ns} {}", text.len());
    }
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    println!(
        " {}",
        status
            .lines()
            .find(|l| l.starts_with("VmHWM:"))
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
    );
}
