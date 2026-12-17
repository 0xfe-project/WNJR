#![cfg(all(
    feature = "jit",
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use std::{fs, path::Path, process::Command};

#[test]
fn native_cli() {
    let cc = Path::new(env!("CARGO_MANIFEST_DIR")).join("../njvm-cc");
    assert!(Command::new("make")
        .current_dir(&cc)
        .arg("wcc")
        .status()
        .unwrap()
        .success());
    let dir = std::env::temp_dir().join(format!("njvm-jit-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let input = dir.join("input.c");
    let module = dir.join("program.njvm");
    let run = |target: &str, source: &str| {
        fs::write(&input, source).unwrap();
        assert!(Command::new(cc.join("wcc"))
            .arg(format!("--target={target}"))
            .arg(&input)
            .arg("-o")
            .arg(&module)
            .status()
            .unwrap()
            .success());
        Command::new(env!("CARGO_BIN_EXE_njvm-jit"))
            .arg(&module)
            .arg("guest")
            .output()
            .unwrap()
    };
    let out = run(
        "native",
        r#"
#include <stdio.h>
#include <stdlib.h>
int main(void) {
  puts("hello");
  int *p = malloc(sizeof(int));
  *p = 42;
  printf("n=%d %.1f\n", *p, 1.5);
  free(p);
  div_t d = div(17, 5);
  fprintf(stdout, "%d %d\n", d.quot, d.rem);
  return 37;
}"#,
    );
    assert_eq!(out.status.code(), Some(37), "{out:?}");
    assert_eq!(out.stdout, b"hello\nn=42 1.5\n3 2\n");
    assert!(out.stderr.is_empty());
    let out = run(
        "native",
        r#"
#include <stdio.h>
static unsigned long half(unsigned long x) { return x / 2; }
int main(int argc, char **argv) {
  puts(argv[1]);
  printf("argc=%d half=%lu\n", argc, half(99));
  return argc;
}"#,
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(out.stdout, b"guest\nargc=2 half=49\n");
    let other = if cfg!(target_arch = "x86_64") {
        "linux-arm64"
    } else {
        "linux-x86_64"
    };
    for (target, source, msg) in [
        (other, "int main(void){return 0;}", "expected host layout"),
        (
            "native",
            "extern int missing_t7(void); int main(void){return missing_t7();}",
            "unresolved host symbol: missing_t7",
        ),
        (
            "native",
            "extern int missing_data_t7; int main(void){return missing_data_t7;}",
            "unresolved host symbol: missing_data_t7",
        ),
    ] {
        let out = run(target, source);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(msg),
            "{out:?}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
