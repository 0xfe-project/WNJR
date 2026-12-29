use wnjr_core::jit_stats_snapshot;
use wnjr_core::{Config, Engine, Tier};
use wnjr_wasi::{wasi_imports_with_config, ThreadsConfig, WasiContextBuilder};

use std::path::PathBuf;
use std::{env, fs, process};

fn main() {
    let args: Vec<String> = env::args().collect();
    process::exit(run_cli(&args));
}

fn run_cli(args: &[String]) -> i32 {
    if args.len() < 2 {
        print_usage(&args[0]);
        return 1;
    }
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print_usage(&args[0]);
        return 0;
    }

    let mut preopens: Vec<(String, PathBuf)> = Vec::new();
    let mut tier = Tier::DEFAULT;
    let mut compile_only = false;
    let mut aot_output: Option<PathBuf> = None;
    let mut allow_precompiled = false;
    let mut compiler_ram_budget: Option<u32> = None;
    let mut parallel_compilation = true;
    let mut remaining_args: Vec<String> = Vec::new();
    let mut i = 1;
    // Support `wnjr-cli compile <in.wasm> -o <out.cwasm>` subcommand.
    if args.get(1).map(String::as_str) == Some("compile") {
        compile_only = true;
        i = 2;
    }
    while i < args.len() {
        if args[i] == "--" {
            remaining_args.extend(args[i + 1..].iter().cloned());
            break;
        } else if args[i] == "--memprof" || args[i] == "--memprof-report" {
            eprintln!("Error: memprof was removed; there is no feature to turn it on");
            return 1;
        } else if args[i] == "--dir" {
            i += 1;
            if i < args.len() {
                let spec = &args[i];
                if let Some((guest, host)) = spec.split_once("::") {
                    if guest.is_empty() || host.is_empty() {
                        eprintln!("Error: --dir expects <guest::host> or <path>");
                        return 1;
                    }
                    preopens.push((guest.to_string(), PathBuf::from(host)));
                } else {
                    preopens.push((".".to_string(), PathBuf::from(spec)));
                }
            } else {
                eprintln!("Error: --dir requires <guest::host> or <path>");
                return 1;
            }
        } else if args[i] == "--engine" || args[i] == "--backend" {
            let flag = args[i].clone();
            i += 1;
            if i >= args.len() {
                eprintln!("Error: {} requires one of: {}", flag, engine_names());
                return 1;
            }
            let Some(parsed) = Tier::parse_str(&args[i]) else {
                eprintln!(
                    "Error: engine '{}' is not in this build; it has: {}",
                    args[i],
                    engine_names(),
                );
                return 1;
            };
            tier = parsed;
        } else if args[i] == "--interp" || args[i] == "--interp-stats" {
            eprintln!("Error: the interpreter was removed; this build only has the JIT");
            return 1;
        } else if args[i] == "--compile-only" || args[i] == "--no-run" {
            compile_only = true;
        } else if args[i] == "--allow-precompiled" {
            allow_precompiled = true;
        } else if args[i] == "-o" || args[i] == "--output" {
            i += 1;
            if i >= args.len() {
                eprintln!("Error: -o/--output requires a file path");
                return 1;
            }
            aot_output = Some(PathBuf::from(&args[i]));
            compile_only = true;
        } else if args[i] == "--no-parallel-compilation" {
            parallel_compilation = false;
        } else if args[i] == "--compiler-ram-budget" {
            i += 1;
            if i >= args.len() {
                eprintln!(
                    "Error: --compiler-ram-budget requires a byte count (for example 400K, 2M, or a raw number)"
                );
                return 1;
            }
            match parse_byte_size(&args[i]) {
                Some(bytes) => compiler_ram_budget = Some(bytes),
                None => {
                    eprintln!(
                        "Error: --compiler-ram-budget value '{}' is not a valid byte size",
                        args[i]
                    );
                    return 1;
                }
            }
        } else {
            remaining_args.push(args[i].clone());
        }
        i += 1;
    }

    let exit_code = (|| {
        if remaining_args.is_empty() {
            eprintln!("Error: no wasm file specified");
            return 1;
        }

        if compiler_ram_budget.is_none() {
            match env::var("SF_NANO_COMPILER_RAM_BUDGET") {
                Ok(value) => match parse_byte_size(&value) {
                    Some(bytes) => compiler_ram_budget = Some(bytes),
                    None => {
                        eprintln!(
                            "Error: SF_NANO_COMPILER_RAM_BUDGET value '{}' is not a valid byte size",
                            value
                        );
                        return 1;
                    }
                },
                Err(env::VarError::NotPresent) => {}
                Err(err) => {
                    eprintln!("Error: could not read SF_NANO_COMPILER_RAM_BUDGET: {}", err);
                    return 1;
                }
            }
        }
        let mut config = Config::new()
            .tier(tier)
            .parallel_compilation(parallel_compilation);
        if let Some(bytes) = compiler_ram_budget {
            config = config.compiler_ram_budget_bytes(bytes);
        }
        let engine = match Engine::new(config) {
            Ok(engine) => engine,
            Err(err) => {
                eprintln!("Error: {err}");
                return 1;
            }
        };
        print_engine(tier);

        let path = PathBuf::from(&remaining_args[0]);
        let prog_args: Vec<String> = remaining_args[1..].to_vec();

        let module_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("module");

        let mut wasi_args = vec![module_name.to_string()];
        wasi_args.extend(prog_args);

        let mut ctx_builder = WasiContextBuilder::new().args(&wasi_args);
        let wasi_test_only_specified =
            env::var("WASI_TEST_ONLY_SPECIFIED_VARS").ok().as_deref() == Some("1");
        if wasi_test_only_specified {
            for (key, value) in env::vars() {
                if key != "PATH" && key != "WASI_TEST_ONLY_SPECIFIED_VARS" {
                    ctx_builder = ctx_builder.env(&key, &value);
                }
            }
        } else {
            ctx_builder = ctx_builder.inherit_env();
        }
        if preopens.is_empty() {
            ctx_builder = ctx_builder.preopen_dir(".", std::path::Path::new("."));
        } else {
            for (guest, host) in &preopens {
                ctx_builder = ctx_builder.preopen_dir(guest, host.clone());
            }
        }

        let module = if allow_precompiled {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                match wnjr_core::Module::from_precompiled_file(&path, engine.config()) {
                    Ok(module) => std::sync::Arc::new(module),
                    Err(err) => {
                        eprintln!(
                            "Error loading precompiled AOT image '{}': {}",
                            path.display(),
                            err
                        );
                        return 1;
                    }
                }
            }
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            {
                eprintln!("Error: --allow-precompiled is only supported on Linux x86_64");
                return 1;
            }
        } else {
            let data = match fs::read(&path) {
                Ok(data) => data,
                Err(err) => {
                    eprintln!("Error reading '{}': {}", path.display(), err);
                    return 1;
                }
            };
            let parsed = if let Some(out_path) = aot_output {
                #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                {
                    wnjr_core::Module::new_for_aot_output(
                        module_name,
                        &data,
                        engine.config(),
                        out_path,
                    )
                }
                #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
                {
                    let _ = out_path;
                    Err(wnjr_core::WasmError::invalid(
                        "AOT output is only supported on Linux x86_64",
                    ))
                }
            } else {
                wnjr_core::Module::new_cached(module_name, &data, engine.config())
            };
            match parsed {
                Ok(module) => std::sync::Arc::new(module),
                Err(err) => {
                    eprintln!("Error parsing module: {}", err);
                    return 1;
                }
            }
        };
        let (memory_imports, shared_memory) = match wnjr_wasi::memory_imports_for_module(&module) {
            Ok(provided) => provided,
            Err(err) => {
                eprintln!("Error: {err}");
                return 1;
            }
        };
        // One module for the main instance and every wasi-threads worker:
        // clones share native code, so workers do not JIT.
        let threads = match shared_memory {
            Some(handle) if module.has_function_import("wasi", "thread-spawn") => {
                match ThreadsConfig::from_module_declarations(
                    engine.clone(),
                    std::sync::Arc::clone(&module),
                    handle,
                ) {
                    Ok(config) => Some(config.with_context(ctx_builder.clone())),
                    Err(err) => {
                        eprintln!("Error: {err}");
                        return 1;
                    }
                }
            }
            _ => None,
        };
        let ctx = ctx_builder.build();
        let mut imports = wasi_imports_with_config(ctx, threads);
        imports.extend(memory_imports);

        run_module(&engine, module, &imports, compile_only)
    })();

    exit_code
}

/// Run the module on whichever engine was selected.
///
/// One path for both. The engine was chosen back in argument parsing and
/// `RuntimeWorld` honours it; nothing from here down knows or cares which one
/// is underneath.
fn run_module(
    engine: &Engine,
    module: std::sync::Arc<wnjr_core::Module>,
    imports: &[wnjr_core::Import],
    compile_only: bool,
) -> i32 {
    use wnjr_core::RuntimeWorld;

    let mut world = RuntimeWorld::new();
    // ThreadsConfig may hold the same Arc; a clone shares the code cache.
    let module_owned = std::sync::Arc::try_unwrap(module).unwrap_or_else(|arc| (*arc).clone());
    let instance_id = match world.instantiate(engine, module_owned, imports) {
        Ok(instance_id) => instance_id,
        Err(err) => {
            eprintln!("Error instantiating module: {}", err.error());
            return 1;
        }
    };

    if compile_only {
        print_native_stats();
        return 0;
    }

    let instance = world
        .instance(instance_id)
        .expect("newly instantiated module missing from runtime world");
    let entry = if instance.has_function_export("_start") {
        "_start"
    } else {
        "main"
    };
    let result = world.invoke(instance_id, entry, &[]);

    print_native_stats();

    match result {
        Ok(_) => 0,
        Err(err) => {
            if let Some(code) = err.exit_code() {
                return code;
            }
            eprintln!("Error: {}", err);
            1
        }
    }
}

fn print_usage(program_name: &str) {
    eprintln!("WNJR — WebAssembly JIT runtime");
    eprintln!();
    eprintln!("USAGE:");
    eprintln!(
        "  {program_name} [--engine <name>] [--compile-only] [--no-parallel-compilation] [--dir <guest::host|path>] <wasm-file> [args...]"
    );
    eprintln!();
    eprintln!("Run a WebAssembly module with WASI support.");
    eprintln!();
    eprintln!("OPTIONS:");
    eprintln!(
        "  --engine <name>           Select the execution engine: {} (--backend is an alias).",
        engine_names()
    );
    eprintln!("  --compile-only, --no-run  Compile/instantiate the module without invoking it.");
    eprintln!("  --no-parallel-compilation Force deterministic serial eager compilation.");
    eprintln!("  --compiler-ram-budget <n> Override the per-function compiler RAM budget.");
    eprintln!("  --dir <guest::host|path>  Preopen a host directory (repeatable).");
}

fn parse_byte_size(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (digits, suffix) = trimmed.split_at(
        trimmed
            .find(|ch: char| !ch.is_ascii_digit())
            .unwrap_or(trimmed.len()),
    );
    if digits.is_empty() {
        return None;
    }
    let value = digits.parse::<u64>().ok()?;
    let multiplier = match suffix.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        _ => return None,
    };
    value.checked_mul(multiplier)?.try_into().ok()
}

fn print_native_stats() {
    let s = jit_stats_snapshot();
    {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else if cfg!(target_arch = "arm") {
            "armv7a"
        } else if cfg!(target_arch = "riscv32") {
            "riscv32"
        } else if cfg!(target_arch = "riscv64") {
            "riscv64"
        } else {
            "unknown"
        };
        eprintln!(
            "[{arch}] (func:{}, ssa:{}, mir:{}, code:{}, compiles:{})",
            s.groups, s.ssa_ops, s.mir_ops, s.bytes_emitted, s.compiles
        );
    }
}

/// The engine names this build accepts, for error messages.
fn engine_names() -> String {
    let mut names: Vec<&str> = Tier::ALL.iter().map(|t| t.as_str()).collect();
    names.push("auto");
    names.join(", ")
}

/// Announce the engine on stderr: stdout belongs to the guest program, which
/// the benchmark harness checksums.
fn print_engine(tier: Tier) {
    match tier {
        Tier::Jit => eprintln!(
            "[runtime] jit backend={}",
            wnjr_core::active_native_backend_name()
        ),
    }
}
