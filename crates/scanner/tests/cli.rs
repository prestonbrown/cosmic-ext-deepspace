use std::process::Command;

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_dspace-scan"));
    c.arg("-q");
    c
}

#[test]
fn human_output_is_sorted_and_shaped() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zz-small"), vec![0u8; 512]).unwrap();
    std::fs::write(dir.path().join("aa-big"), vec![0u8; 16384]).unwrap();
    let out = bin().arg(dir.path()).output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let mut lines = stdout.lines();
    let root_line = lines.next().unwrap();
    assert!(root_line.ends_with(dir.path().file_name().unwrap().to_str().unwrap()));
    let first_child = lines.next().unwrap();
    assert!(first_child.contains("aa-big"), "largest first: {stdout}");
    let second_child = lines.next().unwrap();
    assert!(second_child.contains("zz-small"), "{stdout}");
}

#[test]
fn json_mode_emits_wire_lines() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("f"), b"x").unwrap();
    let out = bin().arg("--json").arg(dir.path()).output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let types: Vec<String> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned))
        .collect();
    assert!(types.iter().any(|t| t == "node"));
    assert!(types.iter().any(|t| t == "done"));
    // every line is valid JSON of a known event type:
    for t in &types {
        assert!(["node", "progress", "done", "error"].contains(&t.as_str()));
    }
}

#[test]
fn bad_root_fails_with_code_1() {
    let out = bin().arg("/definitely/not/here").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn depth_zero_emits_only_root_line() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("f"), vec![0u8; 512]).unwrap();
    std::fs::create_dir(dir.path().join("d")).unwrap();
    std::fs::write(dir.path().join("d/g"), vec![0u8; 512]).unwrap();
    let out = bin()
        .arg("--depth")
        .arg("0")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "expected only the root line: {stdout}");
    assert!(lines[0].ends_with(dir.path().file_name().unwrap().to_str().unwrap()));
}

#[test]
fn pseudo_root_is_refused() {
    let out = bin().arg("/proc").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("kernel filesystem"));
}

#[test]
fn unwalkable_root_fails_with_code_1() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root (or another privileged user) bypasses directory permissions, so
    // the failure mode under test cannot occur.
    if std::fs::read_dir(dir.path()).is_ok() {
        return;
    }
    let out = bin().arg(dir.path()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("no scan results"), "stderr: {stderr}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.is_empty(), "no tree on stdout: {stdout}");
}

#[test]
fn json_nodes_come_children_first_with_counts_and_done_last() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("d/e")).unwrap();
    std::fs::write(dir.path().join("d/e/g"), vec![1u8; 100]).unwrap();
    std::fs::write(dir.path().join("d/h"), vec![1u8; 100]).unwrap();
    std::fs::write(dir.path().join("f"), vec![1u8; 100]).unwrap();
    let out = bin()
        .arg("--json")
        .arg("--apparent")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let root = dir.path().to_str().unwrap();
    let names: Vec<(String, u64, u64)> = lines
        .iter()
        .filter(|v| v["type"] == "node")
        .map(|v| {
            let p = v["path"].as_str().unwrap();
            let rel = p.strip_prefix(root).unwrap().trim_start_matches('/');
            (
                rel.to_string(),
                v["size"].as_u64().unwrap(),
                v["entries"].as_u64().unwrap(),
            )
        })
        .collect();
    let pos = |n: &str| names.iter().position(|(p, ..)| p == n).unwrap();
    assert_eq!(names.len(), 6);
    assert!(pos("d/e/g") < pos("d/e") && pos("d/e") < pos("d"));
    assert!(pos("d/h") < pos("d") && pos("d") < pos(""));
    assert!(pos("f") < pos(""));
    assert_eq!(names[pos("")].2, 5);
    assert_eq!(names[pos("d")].2, 3);
    assert_eq!(names[pos("d/e")].2, 1);
    assert_eq!(names[pos("f")].2, 0);
    // Apparent sizes: three files of 100 bytes plus the folders themselves.
    assert!(names[pos("d/e/g")].1 == 100 && names[pos("")].1 >= 300);
    let done = lines.last().unwrap();
    assert_eq!(done["type"], "done");
    assert_eq!(done["entries"], 5);
    assert_eq!(done["total"], names[pos("")].1);
}

#[test]
fn a_single_file_is_a_one_node_scan() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("only");
    std::fs::write(&f, vec![1u8; 100]).unwrap();
    let out = bin()
        .arg("--json")
        .arg("--apparent")
        .arg(&f)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let kinds: Vec<String> = stdout
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(kinds, ["node", "done"]);
}
