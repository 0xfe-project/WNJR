//! `njvm <module.mp> <out.wasm>`: lower a NJVM-IR module and write the wasm.
//!
//! This is the release binary: it reads the format the front end writes and
//! produces the module a WASI host runs, and does nothing else. No engine, no
//! JIT, so it builds for the target it emits for.

use std::process::ExitCode;

const USAGE: &str = "usage: njvm <module.mp> <out.wasm>";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("njvm: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output] = args.as_slice() else {
        eprintln!("{USAGE}");
        return Ok(ExitCode::from(2));
    };
    let bytes = std::fs::read(input).map_err(|e| format!("{input}: {e}"))?;
    let module = njvm_io::decode_module(&bytes).map_err(|e| format!("{input}: {e}"))?;
    let wasm = njvm_link::emit(&module)?;
    std::fs::write(output, &wasm).map_err(|e| format!("{output}: {e}"))?;
    Ok(ExitCode::SUCCESS)
}
