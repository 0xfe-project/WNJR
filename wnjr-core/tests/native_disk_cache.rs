//! Run each load in a fresh process so neither shared code nor process-local
//! addresses can satisfy the cache hit.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::{fs, process::Command};
use wnjr_core::{jit_stats_snapshot, Config, Engine, Module, RuntimeWorld, Value};

#[test]
fn native_disk_cache() {
    if let Ok(expected) = std::env::var("WNJR_TEST_EXPECT_COMPILES") {
        let wasm = wat::parse_str(
            r#"(module
            (memory 1)
            (func $double (param i32) (result i32) local.get 0 local.get 0 i32.add)
            (func (export "run") (param i32) (result i32)
              local.get 0 call $double i32x4.splat i32x4.extract_lane 1)
            (func (export "load") (param i32) (result i32) local.get 0 i32.load))"#,
        )
        .unwrap();
        let engine = Engine::new(Config::new()).unwrap();
        let module = Module::new_cached("cache", &wasm, engine.config()).unwrap();
        let mut world = RuntimeWorld::new();
        let id = world.instantiate(&engine, module, &[]).unwrap();
        assert_eq!(
            world.invoke(id, "run", &[Value::I32(21)]).unwrap(),
            [Value::I32(42)]
        );
        assert!(world.invoke(id, "load", &[Value::I32(65536)]).is_err());
        assert_eq!(
            jit_stats_snapshot().compiles,
            expected.parse::<usize>().unwrap()
        );
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "wnjr-cache-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let run = |expected: &str, enabled: &str| {
        let output = Command::new(std::env::current_exe().unwrap())
            .env("WNJR_CACHE_DIR", &dir)
            .env("WNJR_CACHE", enabled)
            .env("WNJR_TEST_EXPECT_COMPILES", expected)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run("1", "1");
    let file = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    run("0", "1");
    run("1", "0");
    let mut bytes = fs::read(&file).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&file, bytes).unwrap();
    run("1", "1");
    run("0", "1");
    fs::remove_dir_all(dir).unwrap();
}
