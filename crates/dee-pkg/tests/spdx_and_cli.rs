use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use dee_pkg::analyze_bytes;
use dee_pkg::rules::{classify_license, LicenseClass, Severity};

static NEXT_TMP_ID: AtomicUsize = AtomicUsize::new(1);

struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dee-pkg-test-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn spdx_parenthesized_or_with_mandatory_gpl_triggers_pkg02() {
    assert_eq!(
        classify_license("(MIT OR Apache-2.0) AND (GPL-3.0-only)"),
        (LicenseClass::StrongCopyleft, false)
    );
    assert_eq!(
        classify_license("(MIT OR Apache-2.0) AND GPL-3.0-only"),
        (LicenseClass::StrongCopyleft, false)
    );
    assert_eq!(
        classify_license("GPL-3.0-only AND (MIT OR Apache-2.0)"),
        (LicenseClass::StrongCopyleft, false)
    );

    let lockfile = r#"{
  "name": "copyleft-audit-target",
  "lockfileVersion": 3,
  "packages": {
    "": {
      "name": "copyleft-audit-target",
      "dependencies": {
        "pkg-paren-both": "1.0.0",
        "pkg-paren-left": "1.0.0"
      }
    },
    "node_modules/pkg-paren-both": {
      "version": "1.0.0",
      "resolved": "https://registry.npmjs.org/pkg-paren-both/-/pkg-paren-both-1.0.0.tgz",
      "integrity": "sha512-YWJjZA==",
      "license": "(MIT OR Apache-2.0) AND (GPL-3.0-only)"
    },
    "node_modules/pkg-paren-left": {
      "version": "1.0.0",
      "resolved": "https://registry.npmjs.org/pkg-paren-left/-/pkg-paren-left-1.0.0.tgz",
      "integrity": "sha512-YWJjZA==",
      "license": "(MIT OR Apache-2.0) AND GPL-3.0-only"
    }
  }
}"#;

    let (_, report) = analyze_bytes(lockfile.as_bytes(), "package-lock.json").unwrap();
    assert_eq!(report.licenses.strong_copyleft, 2);
    assert_eq!(report.licenses.strong_copyleft_prod, 2);
    assert_eq!(report.rule_count("PKG-02"), 2);

    for pkg_name in ["pkg-paren-both", "pkg-paren-left"] {
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "PKG-02" && f.package == pkg_name)
            .unwrap_or_else(|| panic!("expected PKG-02 finding for {pkg_name}"));
        assert_eq!(finding.severity, Severity::Critical);
    }
}

#[test]
fn spdx_precedence_with_exceptions_and_deep_nesting_bounds() {
    // AND binds tighter than OR per SPDX specification
    assert_eq!(
        classify_license("MIT OR Apache-2.0 AND GPL-3.0-only"),
        (LicenseClass::Permissive, false)
    );
    assert_eq!(
        classify_license("GPL-3.0-only AND MIT OR Apache-2.0"),
        (LicenseClass::Permissive, false)
    );
    assert_eq!(
        classify_license("((MIT OR ISC) AND (Apache-2.0 OR BSD-3-Clause))"),
        (LicenseClass::Permissive, false)
    );

    // Commutative LGPL vs non-LGPL weak copyleft
    assert_eq!(
        classify_license("MPL-2.0 OR LGPL-2.1-only"),
        (LicenseClass::WeakCopyleft, false)
    );
    assert_eq!(
        classify_license("LGPL-2.1-only OR MPL-2.0"),
        (LicenseClass::WeakCopyleft, false)
    );
    assert_eq!(
        classify_license("MPL-2.0 AND LGPL-2.1-only"),
        (LicenseClass::WeakCopyleft, true)
    );
    assert_eq!(
        classify_license("LGPL-2.1-only AND MPL-2.0"),
        (LicenseClass::WeakCopyleft, true)
    );

    // WITH exceptions
    assert_eq!(
        classify_license("GPL-3.0-only WITH Classpath-exception-2.0"),
        (LicenseClass::WeakCopyleft, false)
    );
    assert_eq!(
        classify_license("Apache-2.0 WITH LLVM-exception"),
        (LicenseClass::Permissive, false)
    );
    assert_eq!(
        classify_license("MIT AND GPL-3.0-only WITH Classpath-exception-2.0"),
        (LicenseClass::WeakCopyleft, false)
    );
    assert_eq!(
        classify_license("(GPL-3.0-only WITH Classpath-exception-2.0) AND GPL-3.0-only"),
        (LicenseClass::StrongCopyleft, false)
    );
    assert_eq!(
        classify_license("GPL-3.0-only WITH Unknown-Custom-Exception"),
        (LicenseClass::StrongCopyleft, false)
    );
    assert_eq!(
        classify_license("AGPL-3.0-only WITH Classpath-exception-2.0"),
        (LicenseClass::StrongCopyleft, false)
    );

    // Bounded recursion depth: maliciously nested parens never stack-overflow or hide GPL
    let open_only = "(".repeat(10_000);
    assert_eq!(classify_license(&open_only), (LicenseClass::Unknown, false));

    let deep_gpl = format!("{}GPL-3.0-only{}", "(".repeat(2_000), ")".repeat(2_000));
    assert_eq!(
        classify_license(&deep_gpl),
        (LicenseClass::StrongCopyleft, false)
    );

    let deep_mit = format!("{}MIT{}", "(".repeat(2_000), ")".repeat(2_000));
    assert_eq!(classify_license(&deep_mit), (LicenseClass::Permissive, false));
}

#[test]
fn cli_sbom_exits_nonzero_on_parse_failure_and_zero_on_valid_input() {
    let bin = env!("CARGO_BIN_EXE_dee-pkg");
    let tmp = ScopedTempDir::new("sbom");

    let bad_file = tmp.path.join("package-lock.json");
    fs::write(&bad_file, b"{broken json").unwrap();

    let bad_out = Command::new(bin)
        .args(["sbom", bad_file.to_str().unwrap()])
        .output()
        .expect("run dee-pkg sbom on invalid file");
    assert!(
        !bad_out.status.success(),
        "expected non-zero exit code for invalid sbom input, got {:?}",
        bad_out.status
    );
    let bad_stdout = String::from_utf8_lossy(&bad_out.stdout);
    assert!(bad_stdout.contains("\"ok\":false"));

    // Also verify stdin ("-") parse failure exits non-zero
    let mut child = Command::new(bin)
        .args(["sbom", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn dee-pkg sbom -");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"not a valid lockfile!!!")
        .unwrap();
    let bad_stdin_out = child.wait_with_output().unwrap();
    assert!(!bad_stdin_out.status.success());

    // Valid lockfile via stdin succeeds with exit code 0
    let valid_cargo = br#"version = 3

[[package]]
name = "app"
version = "0.1.0"
dependencies = ["libc"]

[[package]]
name = "libc"
version = "0.2.155"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "97b3888a4aecf77e811145cadf6eef5901f4782c53886191b2f693f24761847c"
"#;
    let mut ok_child = Command::new(bin)
        .args(["sbom", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn dee-pkg sbom - valid");
    ok_child
        .stdin
        .take()
        .unwrap()
        .write_all(valid_cargo)
        .unwrap();
    let ok_out = ok_child.wait_with_output().unwrap();
    assert!(ok_out.status.success());
    let ok_stdout = String::from_utf8_lossy(&ok_out.stdout);
    assert!(ok_stdout.contains("\"bomFormat\":\"CycloneDX\""));
}

#[test]
fn cli_sweep_and_bench_validate_threads_flag() {
    let bin = env!("CARGO_BIN_EXE_dee-pkg");
    let tmp = ScopedTempDir::new("threads");
    let lock = tmp.path.join("Cargo.lock");
    fs::write(
        &lock,
        "version = 3\n\n[[package]]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let dir_arg = tmp.path.to_str().unwrap();

    for bad_args in [
        vec!["sweep", dir_arg, "--threads"],
        vec!["sweep", dir_arg, "--threads", "0"],
        vec!["sweep", dir_arg, "--threads", "abc"],
        vec!["sweep", dir_arg, "--threads=0"],
        vec!["bench", dir_arg, "--threads"],
        vec!["bench", dir_arg, "--threads", "0"],
        vec!["bench", dir_arg, "--threads", "1,0"],
        vec!["bench", dir_arg, "--threads", "1,,2"],
        vec!["bench", dir_arg, "--threads", "abc"],
        vec!["bench", dir_arg, "--threads="],
    ] {
        let out = Command::new(bin).args(&bad_args).output().unwrap();
        assert!(
            !out.status.success(),
            "expected failure for args {:?}, got exit {:?}",
            bad_args,
            out.status
        );
    }

    let ok_sweep = Command::new(bin)
        .args(["sweep", dir_arg, "--threads", "2", "--json"])
        .output()
        .unwrap();
    assert!(ok_sweep.status.success());
    assert!(String::from_utf8_lossy(&ok_sweep.stdout).contains("\"threads\":2"));

    let ok_bench = Command::new(bin)
        .args(["bench", dir_arg, "--threads", "1,2", "--iters", "2"])
        .output()
        .unwrap();
    assert!(ok_bench.status.success());
    assert!(String::from_utf8_lossy(&ok_bench.stdout).contains("\"threads\":2"));
}
