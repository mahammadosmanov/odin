//! Every eval task parses and its check fails on the untouched repo
//! (`evals/README.md`), so a pass always means the agent did the work.

use std::path::Path;

fn copy(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir(&target).unwrap();
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

#[test]
fn every_check_fails_on_the_untouched_repo() {
    let evals = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals");
    let mut count = 0;
    for entry in std::fs::read_dir(&evals).unwrap() {
        let dir = entry.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let task: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("task.json")).unwrap()).unwrap();
        assert!(task["prompt"].is_string(), "{}", dir.display());
        let work = tempfile::tempdir().unwrap();
        copy(&dir.join("repo"), work.path());
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(task["check"].as_str().unwrap())
            .current_dir(work.path())
            .output()
            .unwrap()
            .status;
        assert!(!status.success(), "{} passes untouched", dir.display());
        count += 1;
    }
    assert!(count >= 11, "{count} tasks");
}
