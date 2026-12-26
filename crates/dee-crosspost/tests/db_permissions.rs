#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn cmd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_dee-crosspost"))
}

fn with_temp_home(command: &mut Command, home: &TempDir) {
    command.env("HOME", home.path());
    command.env("XDG_DATA_HOME", home.path().join(".local/share"));
}

fn locate_db_path(home: &Path) -> PathBuf {
    let candidates = [
        home.join("Library")
            .join("Application Support")
            .join("dee-crosspost")
            .join("crosspost.db"),
        home.join(".local")
            .join("share")
            .join("dee-crosspost")
            .join("crosspost.db"),
    ];
    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    panic!(
        "crosspost.db not found under temp home {} (checked {:?})",
        home.display(),
        candidates
    );
}

#[test]
fn cli_auth_set_token_enforces_0700_dir_and_0600_db_permissions() {
    let home = TempDir::new().expect("temp dir");

    let mut set = cmd();
    with_temp_home(&mut set, &home);
    set.args([
        "auth",
        "set-token",
        "--platform",
        "x",
        "--token",
        "oauth-secret-token-xyz",
        "--json",
    ])
    .assert()
    .success()
    .stdout(predicate::str::contains("\"ok\":true"));

    let db_path = locate_db_path(home.path());
    let db_dir = db_path.parent().expect("parent dir");

    let dir_mode = fs::metadata(db_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        dir_mode, 0o700,
        "expected newly created parent dir {} to be 0o700, got {:04o}",
        db_dir.display(),
        dir_mode
    );

    let db_mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        db_mode, 0o600,
        "expected {} to be 0o600, got {:04o}",
        db_path.display(),
        db_mode
    );
}

#[test]
fn cli_reopen_tightens_world_readable_db_and_wal_shm_files() {
    let home = TempDir::new().expect("temp dir");

    let mut init = cmd();
    with_temp_home(&mut init, &home);
    init.args(["auth", "status", "--json"]).assert().success();

    let db_path = locate_db_path(home.path());
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);

    let mut shm_os = db_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    let shm_path = PathBuf::from(shm_os);

    fs::write(&wal_path, b"").unwrap();
    fs::write(&shm_path, b"").unwrap();
    for p in [&db_path, &wal_path, &shm_path] {
        fs::set_permissions(p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    let mut status = cmd();
    with_temp_home(&mut status, &home);
    status.args(["auth", "status", "--json"]).assert().success();

    for p in [&db_path, &wal_path, &shm_path] {
        let mode = fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode,
            0o600,
            "expected {} to be tightened to 0o600, got {:04o}",
            p.display(),
            mode
        );
    }
}

#[test]
fn cli_preserves_existing_0755_parent_dir_permissions() {
    let home = TempDir::new().expect("temp dir");
    let candidate_dirs = [
        home.path()
            .join("Library")
            .join("Application Support")
            .join("dee-crosspost"),
        home.path()
            .join(".local")
            .join("share")
            .join("dee-crosspost"),
    ];
    for dir in &candidate_dirs {
        fs::create_dir_all(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut status = cmd();
    with_temp_home(&mut status, &home);
    status
        .args(["auth", "status", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"ok\":true"));

    let db_path = locate_db_path(home.path());
    let db_dir = db_path.parent().expect("parent dir");

    let dir_mode = fs::metadata(db_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        dir_mode,
        0o755,
        "expected existing shared parent dir {} to remain 0o755, got {:04o}",
        db_dir.display(),
        dir_mode
    );

    let db_mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        db_mode,
        0o600,
        "expected {} to be 0o600, got {:04o}",
        db_path.display(),
        db_mode
    );
}

#[test]
fn cli_succeeds_when_sidecars_are_missing() {
    let home = TempDir::new().expect("temp dir");

    let mut init = cmd();
    with_temp_home(&mut init, &home);
    init.args(["auth", "status", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"ok\":true"));

    let db_path = locate_db_path(home.path());
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut s = db_path.as_os_str().to_os_string();
        s.push(suffix);
        assert!(
            !PathBuf::from(&s).exists(),
            "expected no sidecar file {:?}",
            s
        );
    }

    let mut reopen = cmd();
    with_temp_home(&mut reopen, &home);
    reopen
        .args(["auth", "status", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"ok\":true"));

    let db_mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(db_mode, 0o600);
}
