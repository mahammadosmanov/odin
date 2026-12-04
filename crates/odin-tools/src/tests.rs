use super::*;

fn setup() -> (tempfile::TempDir, Context) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ctx = Context::new(root.clone(), root.join(".spill"));
    (dir, ctx)
}

async fn run(tool: Tool, input: serde_json::Value, ctx: &Context) -> Output {
    tool.run(&input.to_string(), "call_1", ctx, None).await
}

#[tokio::test]
async fn read_numbers_lines_and_pages() {
    let (_dir, ctx) = setup();
    std::fs::write(ctx.cwd.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    let out = run(Tool::Read, json!({"path": "a.txt"}), &ctx).await;
    assert_eq!(out.content, "     1\tone\n     2\ttwo\n     3\tthree\n");
    let out = run(
        Tool::Read,
        json!({"path": "a.txt", "offset": 2, "limit": 1}),
        &ctx,
    )
    .await;
    assert_eq!(
        out.content,
        "     2\ttwo\n[1 more lines. Continue with offset 3.]\n"
    );
    assert!(
        run(Tool::Read, json!({"path": "a.txt", "offset": 9}), &ctx)
            .await
            .is_error
    );
    assert!(run(Tool::Read, json!({"path": "."}), &ctx).await.is_error);
    std::fs::write(ctx.cwd.join("b.bin"), [0u8, 1, 2]).unwrap();
    assert!(
        run(Tool::Read, json!({"path": "b.bin"}), &ctx)
            .await
            .is_error
    );
}

#[tokio::test]
async fn write_needs_a_fresh_read_to_overwrite() {
    let (_dir, ctx) = setup();
    let out = run(
        Tool::Write,
        json!({"path": "new/dir/f.txt", "content": "hi"}),
        &ctx,
    )
    .await;
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(
        std::fs::read_to_string(ctx.cwd.join("new/dir/f.txt")).unwrap(),
        "hi"
    );

    std::fs::write(ctx.cwd.join("old.txt"), "x").unwrap();
    let out = run(
        Tool::Write,
        json!({"path": "old.txt", "content": "y"}),
        &ctx,
    )
    .await;
    assert!(
        out.is_error && out.content.contains("Read old.txt"),
        "{}",
        out.content
    );
    run(Tool::Read, json!({"path": "old.txt"}), &ctx).await;
    assert!(
        !run(
            Tool::Write,
            json!({"path": "old.txt", "content": "y"}),
            &ctx
        )
        .await
        .is_error
    );
}

#[tokio::test]
async fn edit_replaces_unique_text_and_detects_stale_files() {
    let (_dir, ctx) = setup();
    let file = ctx.cwd.join("main.rs");
    std::fs::write(&file, "let a = 1;\nlet b = 1;\n").unwrap();
    let edit = |old: &str, new: &str, all: bool| json!({"path": "main.rs", "old_string": old, "new_string": new, "replace_all": all});

    assert!(
        run(Tool::Edit, edit("a = 1", "a = 2", false), &ctx)
            .await
            .is_error
    ); // not read yet
    run(Tool::Read, json!({"path": "main.rs"}), &ctx).await;
    let out = run(Tool::Edit, edit("= 1", "= 3", false), &ctx).await;
    assert!(
        out.is_error && out.content.contains("2 times"),
        "{}",
        out.content
    );
    assert!(
        !run(Tool::Edit, edit("a = 1", "a = 2", false), &ctx)
            .await
            .is_error
    );
    assert!(!run(Tool::Edit, edit("1;", "5;", true), &ctx).await.is_error);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "let a = 2;\nlet b = 5;\n"
    );
    assert!(
        run(Tool::Edit, edit("missing", "x", false), &ctx)
            .await
            .is_error
    );

    // A change made outside the agent makes its view stale.
    std::fs::write(&file, "changed elsewhere, longer\n").unwrap();
    let out = run(Tool::Edit, edit("changed", "x", false), &ctx).await;
    assert!(out.content.contains("changed since"), "{}", out.content);
}

#[tokio::test]
async fn bash_merges_streams_reports_exit_codes_and_scrubs_env() {
    let (_dir, mut ctx) = setup();
    let out = run(
        Tool::Bash,
        json!({"command": "echo out; echo err >&2"}),
        &ctx,
    )
    .await;
    assert_eq!(out.content, "out\nerr\n");
    let out = run(Tool::Bash, json!({"command": "exit 3"}), &ctx).await;
    assert!(out.content.ends_with("[exit code: 3]"), "{}", out.content);

    // env_remove affects only the child process, not this test process.
    ctx.scrub_env = vec!["HOME".into()];
    let out = run(
        Tool::Bash,
        json!({"command": "echo \"[${HOME:-unset}]\""}),
        &ctx,
    )
    .await;
    assert_eq!(out.content, "[unset]\n");
}

#[tokio::test]
async fn bash_timeout_kills_the_process_group() {
    let (_dir, ctx) = setup();
    let started = std::time::Instant::now();
    let out = run(
        Tool::Bash,
        json!({"command": "sleep 30 & sleep 30; echo never", "timeout_ms": 300}),
        &ctx,
    )
    .await;
    assert!(
        out.is_error && out.content.contains("timed out"),
        "{}",
        out.content
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn grep_and_glob_respect_gitignore() {
    let (_dir, ctx) = setup();
    std::fs::create_dir_all(ctx.cwd.join(".git")).unwrap();
    std::fs::create_dir_all(ctx.cwd.join("src")).unwrap();
    std::fs::create_dir_all(ctx.cwd.join("target")).unwrap();
    std::fs::write(ctx.cwd.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(ctx.cwd.join("src/lib.rs"), "fn alpha() {}\nfn beta() {}\n").unwrap();
    std::fs::write(ctx.cwd.join("src/notes.md"), "alpha notes\n").unwrap();
    std::fs::write(ctx.cwd.join("target/gen.rs"), "fn alpha() {}\n").unwrap();

    let out = run(Tool::Grep, json!({"pattern": "fn alpha"}), &ctx).await;
    assert_eq!(out.content, "src/lib.rs:1:fn alpha() {}");
    let out = run(
        Tool::Grep,
        json!({"pattern": "ALPHA", "ignore_case": true, "glob": "*.md"}),
        &ctx,
    )
    .await;
    assert_eq!(out.content, "src/notes.md:1:alpha notes");
    let out = run(Tool::Grep, json!({"pattern": "zzz"}), &ctx).await;
    assert_eq!(out.content, "No matches.");
    assert!(
        run(Tool::Grep, json!({"pattern": "("}), &ctx)
            .await
            .is_error
    );

    let out = run(Tool::Glob, json!({"pattern": "**/*.rs"}), &ctx).await;
    assert_eq!(out.content, "src/lib.rs");
    let out = run(Tool::Glob, json!({"pattern": "*.rs"}), &ctx).await;
    assert!(out.content.ends_with("try **/*.rs"), "{}", out.content);
}

#[tokio::test]
async fn long_output_is_cut_and_saved() {
    let (_dir, ctx) = setup();
    let out = run(
        Tool::Bash,
        json!({"command": "yes 0123456789 | head -n 10000"}),
        &ctx,
    )
    .await;
    assert!(out.content.len() < OUTPUT_LIMIT + 500);
    assert!(out.content.contains("bytes omitted. Full output:"));
    let saved = std::fs::read_to_string(ctx.spill_dir.join("call_1.txt")).unwrap();
    assert_eq!(saved.len(), 110_000);
}

#[tokio::test]
async fn output_ending_in_a_huge_line_then_a_blank_line_is_kept() {
    // pi once returned "(no output)" for this shape (its changelog, 2026-11).
    let (_dir, ctx) = setup();
    let out = run(
        Tool::Bash,
        json!({"command": "head -c 60000 /dev/zero | tr '\\0' a; echo; echo"}),
        &ctx,
    )
    .await;
    assert!(out.content.contains("aaaa"), "{}", out.content.len());
    assert!(!out.content.contains("no output"));
}

#[cfg(unix)]
#[tokio::test]
async fn pipes_devices_and_huge_files_are_not_read_whole() {
    let (_dir, ctx) = setup();
    // A pipe with no writer would block `read` forever; /dev/zero never ends.
    let fifo = ctx.cwd.join("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let huge = ctx.cwd.join("huge.txt");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(MAX_FILE_BYTES + 1)
        .unwrap();
    for path in ["pipe", "/dev/zero", "huge.txt"] {
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run(Tool::Read, json!({"path": path}), &ctx),
        )
        .await
        .unwrap_or_else(|_| panic!("read {path} did not return"));
        assert!(
            out.is_error && out.content.contains("Cannot read"),
            "{path}: {}",
            out.content
        );
    }
    // `write` cannot reach a pipe either: it needs a prior `read`, and the
    // pipe cannot be read.
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(Tool::Write, json!({"path": "pipe", "content": "x"}), &ctx),
    )
    .await
    .expect("write to a pipe did not return");
    assert!(out.is_error, "{}", out.content);
    // The other edit tools refuse them too (no whole-file read of a pipe).
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(
            Tool::HashlineEdit,
            json!({"path": "pipe", "edits": [{"start": "1#abc", "text": "x"}]}),
            &ctx,
        ),
    )
    .await
    .expect("hashline_edit on a pipe did not return");
    assert!(
        out.is_error && out.content.contains("Cannot read"),
        "{}",
        out.content
    );
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(
            Tool::ApplyPatch,
            json!({"input": "*** Begin Patch\n*** Update File: pipe\n@@\n-a\n+b\n*** End Patch"}),
            &ctx,
        ),
    )
    .await
    .expect("apply_patch on a pipe did not return");
    assert!(
        out.is_error && out.content.contains("Cannot read"),
        "{}",
        out.content
    );
    // grep walks past both without opening them.
    std::fs::write(ctx.cwd.join("a.txt"), "needle\n").unwrap();
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(Tool::Grep, json!({"pattern": "needle"}), &ctx),
    )
    .await
    .expect("grep hung on a pipe");
    assert_eq!(out.content, "a.txt:1:needle");
}

#[tokio::test]
async fn endless_output_is_dropped_past_a_capture_limit() {
    let (_dir, ctx) = setup();
    // 40 MB, more than the 32 MB kept.
    let out = run(
        Tool::Bash,
        json!({"command": "head -c 40000000 /dev/zero | tr '\\0' a"}),
        &ctx,
    )
    .await;
    assert!(
        out.content.contains("bytes were dropped"),
        "{}",
        out.content.len()
    );
    let saved = std::fs::metadata(ctx.spill_dir.join("call_1.txt"))
        .unwrap()
        .len();
    assert!(saved < 33 * 1024 * 1024, "{saved}");
    // The saved file is over what `read` loads, so the note says what to use.
    assert!(out.content.contains("too big for read"));
}

#[test]
fn a_failed_save_says_why() {
    let (_dir, mut ctx) = setup();
    // A file where the spill folder should be: create_dir fails.
    let blocker = ctx.cwd.join("blocker");
    std::fs::write(&blocker, "").unwrap();
    ctx.spill_dir = blocker.join("spill");
    let out = cap(Output::ok("x".repeat(OUTPUT_LIMIT * 2)), "a", &ctx);
    assert!(
        out.content.contains("full output not saved: "),
        "{}",
        out.content
    );
    assert!(!out.content.contains("Full output:"));
}

#[cfg(unix)]
#[test]
fn spill_files_are_private_and_open_folders_are_refused() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, ctx) = setup();
    let long = Output::ok("x".repeat(OUTPUT_LIMIT * 2));
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert!(
        cap(long.clone(), "a", &ctx)
            .content
            .contains("Full output:")
    );
    assert_eq!(mode(&ctx.spill_dir), 0o700);
    assert_eq!(mode(&ctx.spill_dir.join("a.txt")), 0o600);
    // A folder others can open (or a symlink to one) is not written to.
    let open = dir.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&ctx.spill_dir, &link).unwrap();
    for spill in [open.clone(), link] {
        let ctx = Context::new(ctx.cwd.clone(), spill.clone());
        let out = cap(long.clone(), "b", &ctx);
        assert!(!out.content.contains("Full output:"), "{}", spill.display());
        assert!(!spill.join("b.txt").exists());
    }
}

#[test]
fn resolve_path_normalizes_and_follows_symlinks() {
    let (_dir, ctx) = setup();
    std::fs::create_dir_all(ctx.cwd.join("real")).unwrap();
    std::os::unix::fs::symlink(ctx.cwd.join("real"), ctx.cwd.join("link")).unwrap();
    assert_eq!(resolve_path(&ctx.cwd, "a/../b/./c"), ctx.cwd.join("b/c"));
    assert_eq!(
        resolve_path(&ctx.cwd, "link/new.txt"),
        ctx.cwd.join("real/new.txt")
    );
    assert_eq!(
        resolve_path(&ctx.cwd, "missing/../../outside"),
        ctx.cwd.parent().unwrap().join("outside")
    );
}

#[test]
fn every_tool_has_a_valid_spec() {
    for tool in Tool::ALL {
        let spec = tool.spec();
        assert_eq!(Tool::from_name(&spec.name), Some(tool));
        assert_eq!(spec.input_schema["type"], "object");
    }
}

#[tokio::test]
async fn dropping_a_running_command_kills_its_process_group() {
    let (_dir, ctx) = setup();
    let pid_file = ctx.cwd.join("child.pid");
    let input = json!({"command": format!("sleep 30 & echo $! > {}; wait", pid_file.display())})
        .to_string();
    // Cancel the call (as an interrupted turn does) once the child exists.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let run = Tool::Bash.run(&input, "c", &ctx, None);
        tokio::pin!(run);
        loop {
            tokio::select! {
                _ = &mut run => break,
                () = tokio::time::sleep(Duration::from_millis(50)) => {
                    if pid_file.exists() { break; }
                }
            }
        }
    })
    .await;
    let pid = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .to_owned();
    // The kill is sent at once, but a loaded machine may take a moment to
    // end the process; poll instead of one fixed wait.
    let alive = || {
        std::process::Command::new("kill")
            .args(["-0", &pid])
            .status()
            .unwrap()
            .success()
    };
    let start = std::time::Instant::now();
    while alive() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(), "background child {pid} survived cancellation");
}

#[tokio::test]
async fn bash_streams_output_as_it_arrives() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
    let (progress, mut chunks) = tokio::sync::mpsc::unbounded_channel();
    let input = serde_json::json!({"command": "printf 'a\\n'; sleep 0.2; printf '\\303\\251\\n'"})
        .to_string();
    let output = Tool::Bash.run(&input, "c7", &ctx, Some(&progress)).await;
    assert_eq!(output.content, "a\né\n");
    let mut seen = String::new();
    let mut parts = 0;
    while let Ok((id, text)) = chunks.try_recv() {
        assert_eq!(id, "c7");
        seen.push_str(&text);
        parts += 1;
    }
    assert_eq!(seen, "a\né\n");
    assert!(parts >= 2, "output came in {parts} part(s)");
}

#[tokio::test]
async fn sandbox_keeps_writes_in_the_workspace_and_blocks_network() {
    if !sandbox_available() {
        return; // Needs sandbox-exec (macOS) or bwrap (Linux).
    }
    // Outside the temp dir, which the sandbox may write to.
    let home = std::env::var("HOME").unwrap();
    let dir = tempfile::tempdir_in(&home).unwrap();
    // A real repo has .git. Bubblewrap only protects folders that exist.
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let mut ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
    ctx.sandbox = true;
    let outside = tempfile::tempdir_in(&home).unwrap();
    let escape = outside.path().join("escape.txt");
    let run = |command: String| {
        let input = serde_json::json!({ "command": command }).to_string();
        let ctx = &ctx;
        async move { Tool::Bash.run(&input, "c", ctx, None).await.content }
    };
    assert_eq!(
        run("echo ok > inside.txt && cat inside.txt".into()).await,
        "ok\n"
    );
    let blocked = run(format!("echo x > {}", escape.display())).await;
    // Linux (bubblewrap) says "Read-only file system"; macOS says "Operation not permitted".
    assert!(
        blocked.contains("Operation not permitted") || blocked.contains("Read-only file system"),
        "{blocked}"
    );
    assert!(!escape.exists());
    let git = run("mkdir .git/hooks-test".into()).await;
    assert!(
        git.contains("Operation not permitted") || git.contains("Read-only file system"),
        "{git}"
    );
    let net = run("curl -s -m 5 -o /dev/null http://1.1.1.1; echo status=$?".into()).await;
    assert!(net.starts_with("status=7"), "{net}");
    // Opting out runs plainly (the guard asks first).
    let input =
        serde_json::json!({ "command": "mkdir .git/outside && echo made", "outside_sandbox": true })
            .to_string();
    assert_eq!(
        Tool::Bash.run(&input, "c", &ctx, None).await.content,
        "made\n"
    );
}

#[test]
fn secret_names() {
    for name in [
        "ANTHROPIC_API_KEY",
        "GITHUB_TOKEN",
        "aws_secret_access_key",
        "DB_PASSWORD",
        "NPM_AUTH",
    ] {
        assert!(is_secret_name(name), "{name}");
    }
    for name in ["PATH", "HOME", "SSH_AUTH_SOCK", "LANG", "TERM"] {
        assert!(!is_secret_name(name), "{name}");
    }
}

#[tokio::test]
async fn undo_restores_the_last_turn() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
    let run = |tool: Tool, input: serde_json::Value| {
        let ctx = &ctx;
        async move { tool.run(&input.to_string(), "c", ctx, None).await }
    };
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    ctx.begin_turn(1);
    run(Tool::Read, serde_json::json!({"path": "a.txt"})).await;
    run(
        Tool::Edit,
        serde_json::json!({"path": "a.txt", "old_string": "one", "new_string": "two"}),
    )
    .await;
    ctx.begin_turn(2);
    run(
        Tool::Edit,
        serde_json::json!({"path": "a.txt", "old_string": "two", "new_string": "three"}),
    )
    .await;
    run(
        Tool::Edit,
        serde_json::json!({"path": "a.txt", "old_string": "three", "new_string": "four"}),
    )
    .await;
    run(
        Tool::Write,
        serde_json::json!({"path": "new.txt", "content": "x"}),
    )
    .await;
    let restored = ctx.undo().unwrap();
    assert_eq!(restored.len(), 2);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "two\n"
    );
    assert!(!dir.path().join("new.txt").exists());
    ctx.undo().unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "one\n"
    );
    assert!(ctx.undo().unwrap().is_empty());
}

/// Undo never overwrites (or deletes) what someone wrote after the tool.
#[tokio::test]
async fn undo_keeps_files_that_changed_since_the_tool_wrote_them() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
    let run = |tool: Tool, input: serde_json::Value| {
        let ctx = &ctx;
        async move { tool.run(&input.to_string(), "c", ctx, None).await }
    };
    let file = |name: &str| dir.path().join(name);
    std::fs::write(file("a.txt"), "one\n").unwrap();
    std::fs::write(file("b.txt"), "one\n").unwrap();
    ctx.begin_turn(1);
    for name in ["a.txt", "b.txt"] {
        run(Tool::Read, serde_json::json!({"path": name})).await;
        run(
            Tool::Edit,
            serde_json::json!({"path": name, "old_string": "one", "new_string": "two"}),
        )
        .await;
    }
    run(
        Tool::Write,
        serde_json::json!({"path": "new.txt", "content": "x"}),
    )
    .await;
    // The user edits one edited file and the new file.
    std::fs::write(file("a.txt"), "mine\n").unwrap();
    std::fs::write(file("new.txt"), "mine too\n").unwrap();
    let restored = ctx.undo().unwrap();
    // Paths come back resolved (macOS: /var is /private/var).
    let names = |paths: &[std::path::PathBuf]| {
        let mut names: Vec<String> = paths
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(&restored), ["b.txt"]);
    assert_eq!(std::fs::read_to_string(file("a.txt")).unwrap(), "mine\n");
    assert_eq!(
        std::fs::read_to_string(file("new.txt")).unwrap(),
        "mine too\n"
    );
    assert_eq!(std::fs::read_to_string(file("b.txt")).unwrap(), "one\n");
    assert_eq!(names(&ctx.kept_by_last_undo()), ["a.txt", "new.txt"]);
}

#[tokio::test]
async fn a_protected_folder_made_in_the_sandbox_is_blocked_or_reported() {
    if !sandbox_available() {
        return;
    }
    let home = std::env::var("HOME").unwrap();
    let dir = tempfile::tempdir_in(&home).unwrap();
    let mut ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
    ctx.sandbox = true;
    let input = serde_json::json!({ "command": "mkdir .git; true" }).to_string();
    let output = Tool::Bash.run(&input, "c", &ctx, None).await.content;
    if dir.path().join(".git").exists() {
        assert!(output.contains("created `.git`"), "{output}");
    } else {
        assert!(!output.contains("[warning"), "{output}");
    }
    assert_eq!(dir.path().join(".git").exists(), cfg!(target_os = "linux"));
}

#[test]
fn the_sandbox_probe_passes_where_the_sandbox_works() {
    if !sandbox_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(crate::sandbox_probe(dir.path()), Ok(()));
}

#[tokio::test]
async fn sandboxed_commands_reach_only_the_egress_proxy() {
    // Linux needs the relay program: see odin-cli's `sandbox_e2e` test.
    if !sandbox_available() || cfg!(target_os = "linux") {
        return;
    }
    let home = std::env::var("HOME").unwrap();
    let dir = tempfile::tempdir_in(&home).unwrap();
    let mut ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
    ctx.sandbox = true;
    // `localhost` is allowlisted but private, so the proxy still refuses it:
    // the test needs no internet.
    ctx.proxy_port = Some(
        crate::proxy::start(vec!["localhost".into()], None)
            .await
            .unwrap(),
    );
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other_port = other.local_addr().unwrap().port();
    let run = |command: String| {
        let input = serde_json::json!({ "command": command }).to_string();
        let ctx = &ctx;
        async move { Tool::Bash.run(&input, "c", ctx, None).await.content }
    };
    let via_proxy =
        run("curl -s -m 5 -o /dev/null -w '%{http_connect}' https://localhost:9/".into()).await;
    assert!(
        via_proxy.starts_with("403") && via_proxy.contains("allowlisted"),
        "the proxy answered: {via_proxy}"
    );
    let direct = run(format!(
        "curl -s -m 5 --noproxy '*' -o /dev/null http://127.0.0.1:{other_port}/; echo status=$?"
    ))
    .await;
    assert!(
        direct.starts_with("status=7"),
        "other local ports stay closed: {direct}"
    );
}

#[tokio::test]
async fn plan_checks_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
    let run = |input: serde_json::Value| {
        let ctx = &ctx;
        async move { Tool::Plan.run(&input.to_string(), "c", ctx, None).await }
    };
    let ok = run(serde_json::json!({"steps": [
        {"step": "read", "status": "completed"},
        {"step": "fix", "status": "in_progress"},
        {"step": "test", "status": "pending"}
    ]}))
    .await;
    assert_eq!(ok.content, "Plan updated: 1 of 3 steps completed.");
    let two = run(serde_json::json!({"steps": [
        {"step": "a", "status": "in_progress"},
        {"step": "b", "status": "in_progress"}
    ]}))
    .await;
    assert!(two.is_error);
    let bad = run(serde_json::json!({"steps": [{"step": "a", "status": "done"}]})).await;
    assert!(bad.is_error);
    assert_eq!(
        Tool::Plan.subject(
            r#"{"steps":[{"step":"a","status":"completed"},{"step":"b","status":"in_progress"}]}"#
        ),
        Some("1/2 done: b".into())
    );
}

#[test]
fn bwrap_arguments_isolate_the_network_and_keep_protected_folders_read_only() {
    let args = crate::sandbox::bwrap_args(std::path::Path::new("/work/app"), None, None);
    let at = |flag: &str| args.iter().position(|arg| arg == flag).unwrap();
    assert!(
        args.contains(&"--unshare-all".to_owned()) && !args.contains(&"--share-net".to_owned())
    );
    assert!(args.contains(&"--new-session".to_owned()));
    assert_eq!(
        args[at("--ro-bind")..at("--ro-bind") + 3],
        ["--ro-bind", "/", "/"]
    );
    // Later mounts win: the workspace bind comes after the read-only root
    // and /tmp, and the protected folders after the workspace.
    assert!(at("--ro-bind") < at("--tmpfs") && at("--tmpfs") < at("--bind"));
    let git = args.iter().position(|arg| arg == "/work/app/.git").unwrap();
    assert_eq!(args[git - 1], "--ro-bind-try");
    assert!(git > at("--bind"));
    assert!(args.windows(2).any(|pair| pair == ["--tmpfs", "/run"]));
    assert_eq!(args.last().unwrap(), "--");

    // With a proxy route, the socket and relay are mounted after /tmp, and
    // the relay wraps whatever program follows.
    let route = crate::proxy::Route {
        socket: "/tmp/p/proxy.sock".into(),
        relay: "/opt/odin".into(),
    };
    let work = std::path::Path::new("/work/app");
    let args = crate::sandbox::bwrap_args(work, Some((4321, &route)), None);
    let end = args.iter().position(|arg| arg == "--").unwrap();
    assert_eq!(
        args[end..],
        [
            "--",
            "/opt/odin",
            "__relay",
            "/tmp/p/proxy.sock",
            "4321",
            "--"
        ]
    );
    let bound = args[..end]
        .windows(2)
        .position(|pair| pair == ["--bind", "/tmp/p/proxy.sock"])
        .unwrap();
    assert!(bound > args.iter().position(|arg| arg == "/tmp").unwrap());

    // The seccomp helper wraps the program, inside the relay when there is
    // one (the relay opens a Unix socket itself).
    let helper = std::path::Path::new("/opt/odin");
    let args = crate::sandbox::bwrap_args(work, Some((4321, &route)), Some(helper));
    let tail = ["4321", "--", "/opt/odin", "__seccomp", "--"].map(str::to_owned);
    assert!(args.ends_with(&tail), "{args:?}");
    let args = crate::sandbox::bwrap_args(work, None, Some(helper));
    assert!(args.ends_with(&tail[1..]), "{args:?}");
}

#[test]
fn loose_replace_handles_indent_and_trailing_spaces_only() {
    // The model dropped the file's 4-space indent and a trailing space.
    let text = "fn main() {\n    let x = 1; \n    if x > 0 {\n        go();\n    }\n}\n";
    let updated = loose_replace(
        text,
        "let x = 1;\nif x > 0 {\n    go();\n}",
        "let x = 2;\nif x > 1 {\n    go();\n}",
    )
    .unwrap();
    assert_eq!(
        updated,
        "fn main() {\n    let x = 2;\n    if x > 1 {\n        go();\n    }\n}\n"
    );
    // CRLF files keep CRLF.
    let crlf = "a\r\n  b\r\nc\r\n";
    assert_eq!(
        loose_replace(crlf, "b", "B\nB2").unwrap(),
        "a\r\n  B\r\n  B2\r\nc\r\n"
    );
    // Different text, uneven indent shifts, or two places: no match.
    assert_eq!(loose_replace(text, "let x = 3;", "y"), None);
    assert_eq!(loose_replace("  a\n    b\n", "a\nb", "z"), None);
    assert_eq!(loose_replace("  a\n  a\n", "a", "z"), None);
    // A fragment of a line is never matched loosely.
    assert_eq!(loose_replace("    let x = 1;\n", "x =  1", "x = 2"), None);
}

#[test]
fn closest_lines_point_at_the_likely_place() {
    let text = "a\nb\nfn total(items: &[Item]) -> u32 {\n    items.len()\n}\nz\n";
    let hint = closest_lines(
        text,
        "fn total(items: Vec<Item>) -> u32 {\n    items.len()\n}",
    );
    assert!(
        hint.contains("     3\tfn total(items: &[Item]) -> u32 {"),
        "{hint}"
    );
    assert!(
        hint.contains("     1\ta") && hint.contains("     6\tz"),
        "{hint}"
    );
    assert_eq!(closest_lines(text, "nothing alike"), "");
}

/// Seeded random text from tokens that the parsers care about, plus
/// multi-byte characters, so slicing bugs show up as panics.
fn random_texts(seed: u64, count: usize) -> Vec<String> {
    const TOKENS: &[&str] = &[
        "*** Begin Patch\n",
        "*** End Patch",
        "*** Update File: ",
        "*** Add File: ",
        "*** Delete File: ",
        "*** Move to: ",
        "@@",
        "@@ fn x",
        "\n",
        "\r\n",
        "\r",
        "+",
        "-",
        " ",
        "---",
        "---\n",
        "name:",
        "description:",
        " |",
        "\t",
        "a",
        "é",
        "😀",
        "\u{200b}",
        "\u{e0041}",
        "(",
        ")",
        ":",
        "*",
        "**",
        "~",
        "/",
        "..",
        ".",
        "rm -rf ",
        "&&",
        ";",
        "|",
        "$HOME",
        "\"",
        "'",
        "data:",
        "event:",
        "id:",
        "{",
        "}",
        "1#abc|",
        "x",
    ];
    let mut state = seed | 1;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    (0..count)
        .map(|_| {
            let len = (next() % 40) as usize;
            (0..len)
                .map(|_| TOKENS[(next() % TOKENS.len() as u64) as usize])
                .collect()
        })
        .collect()
}

#[test]
fn text_parsers_never_panic_on_random_input() {
    // Valid inputs with random tokens spliced in at char boundaries, so the
    // parsers get past their first checks.
    let valid = [
        "*** Begin Patch\n*** Update File: a.rs\n@@ fn main\n-old é\n+new 😀\n context\n*** Add File: b.txt\n+hi\n*** End Patch",
        "---\nname: demo\ndescription: |\n  Does é things.\n  More.\n---\nBody 😀\n",
    ];
    let noise = random_texts(0x0d1e, 3000);
    let mut texts = noise.clone();
    for (index, extra) in noise.iter().enumerate() {
        let base = valid[index % valid.len()];
        let cuts: Vec<usize> = base.char_indices().map(|(at, _)| at).collect();
        let at = cuts[index % cuts.len()];
        let mut text = base.to_owned();
        if index % 3 == 0 {
            text.truncate(at);
        } else if index % 3 == 1 {
            text.insert_str(at, extra);
        }
        texts.push(text);
    }
    let (mut patches, mut skills) = (0, 0);
    for (index, text) in texts.iter().enumerate() {
        let other = &texts[(index * 7 + 3) % texts.len()];
        let _ = patch_paths(text);
        let wrapped = json!({ "input": text }).to_string();
        patches += usize::from(patch_paths(&wrapped).is_ok_and(|paths| !paths.is_empty()));
        skills += usize::from(skill_metadata(text).is_some());
        let _ = loose_replace(text, other, "z");
        let _ = closest_lines(text, other);
        let _ = truncate_chars(text, index % 50);
        let _ = floor_char(text, index % (text.len() + 1));
        let _ = ceil_char(text, index % (text.len() + 1));
    }
    // The valid-based inputs must reach the deep paths, not stop early.
    assert!(
        patches > 100 && skills > 100,
        "{patches} patches, {skills} skills"
    );
}

#[tokio::test]
async fn random_hunks_applied_to_a_real_file_never_panic() {
    let (dir, ctx) = setup();
    let file = dir.path().join("a.rs");
    let original = "fn main() {\n    let é = 1;\n    println!(\"😀 {é}\");\n}\n\nfn other() {}\n";
    let hunk = "@@ fn main() {\n-    let é = 1;\n+    let é = 2;\n     println!(\"😀 {é}\");\n";
    let cuts: Vec<usize> = hunk.char_indices().map(|(at, _)| at).collect();
    let (mut applied, mut refused) = (0, 0);
    // Only the hunk body changes: file headers stay fixed, so no random path
    // can point outside the temp folder (the guard, not the tool, checks paths).
    for (index, extra) in random_texts(0xa11, 1500)
        .iter()
        .filter(|text| !text.contains("***"))
        .enumerate()
    {
        std::fs::write(&file, original).unwrap();
        let mut body = hunk.to_owned();
        body.insert_str(cuts[index % cuts.len()], extra);
        let patch = format!("*** Begin Patch\n*** Update File: a.rs\n{body}*** End Patch");
        let out = run(Tool::ApplyPatch, json!({ "input": patch }), &ctx).await;
        if out.is_error {
            refused += 1;
        } else {
            applied += 1;
        }
    }
    assert!(
        applied > 50 && refused > 50,
        "{applied} applied, {refused} refused"
    );
    // Nothing escaped: only the target file and spill output are here.
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(
        names.iter().all(|name| name == "a.rs" || name == ".spill"),
        "{names:?}"
    );
}

#[tokio::test]
async fn random_hashline_edits_never_panic() {
    let (dir, ctx) = setup();
    let file = dir.path().join("h.rs");
    let original = "fn a() {}\nlet é = 1;\n😀\n\n  indented\nlast\n";
    let lines: Vec<&str> = original.lines().collect();
    // Real tags for lines 1..=6, plus numbers past the end and wrong tags.
    let anchor = |number: usize, good: bool| {
        let tag = match lines.get(number.wrapping_sub(1)) {
            Some(line) if good => crate::hashline::tag(line),
            _ => "fff".to_owned(),
        };
        format!("{number}#{tag}")
    };
    let texts = random_texts(0x4a5, 600);
    let (mut applied, mut refused) = (0, 0);
    for (index, text) in texts.iter().enumerate() {
        std::fs::write(&file, original).unwrap();
        let edits: Vec<serde_json::Value> = (0..1 + index % 3)
            .map(|k| {
                let start = (index + k * 3) % 9;
                let end = (index * 5 + k) % 9;
                json!({
                    "start": anchor(start, index % 7 != 0),
                    "end": (index % 2 == 0).then(|| anchor(end, index % 5 != 0)),
                    "text": text,
                    "insert_after": index % 4 == 0,
                })
            })
            .collect();
        let out = run(
            Tool::HashlineEdit,
            json!({"path": "h.rs", "edits": edits}),
            &ctx,
        )
        .await;
        if out.is_error {
            refused += 1;
            // A refused edit writes nothing.
            assert_eq!(
                std::fs::read_to_string(&file).unwrap(),
                original,
                "{}",
                out.content
            );
        } else {
            applied += 1;
        }
    }
    assert!(
        applied > 30 && refused > 30,
        "{applied} applied, {refused} refused"
    );
}

/// Tool input comes from the model: any JSON, any field type, any number.
/// A tool answers with an error (or a result) and never panics.
#[tokio::test]
async fn tools_never_panic_on_odd_json_input() {
    let (_dir, ctx) = setup();
    std::fs::write(ctx.cwd.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    let values = [
        json!(null),
        json!(true),
        json!(0),
        json!(1),
        json!(2),
        json!(-1),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(1.5),
        json!(1e300),
        json!(""),
        json!("a.txt"),
        json!("../../etc/passwd"),
        json!("x".repeat(5000)),
        json!("日本語\u{0}\u{1b}"),
        json!([]),
        json!([1, "a"]),
        json!({}),
        json!({"a": {"b": [1, 2, {"c": null}]}}),
    ];
    let fields = [
        "path",
        "file_path",
        "offset",
        "limit",
        "pattern",
        "glob",
        "ignore_case",
        "max_results",
        "command",
        "timeout_ms",
        "outside_sandbox",
        "content",
        "old_string",
        "new_string",
        "replace_all",
        "input",
        "action",
        "query",
        "name",
        "plan",
        "edits",
        "tag",
        "line",
        "text",
    ];
    let mut state = 0x7001_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for tool in Tool::ALL {
        for _ in 0..600 {
            // Start from valid fields so the odd ones reach deep code.
            let mut object = serde_json::Map::new();
            if next(2) == 0 {
                for (name, value) in [("path", "a.txt"), ("pattern", "one"), ("old_string", "one")]
                {
                    object.insert(name.to_owned(), json!(value));
                }
            }
            for _ in 0..next(5) {
                object.insert(
                    fields[next(fields.len())].to_owned(),
                    values[next(values.len())].clone(),
                );
            }
            let input = if next(10) == 0 {
                values[next(values.len())].to_string()
            } else {
                serde_json::Value::Object(object).to_string()
            };
            // `bash` runs real commands: only inputs whose command is not a
            // string or is empty reach it here, so nothing odd is executed.
            if tool == Tool::Bash && input.contains("\"command\":\"") {
                continue;
            }
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                tool.run(&input, "call_1", &ctx, None),
            )
            .await
            .unwrap_or_else(|_| panic!("{} hung on {input}", tool.name()));
        }
    }
}

#[tokio::test]
async fn read_with_extreme_offset_and_limit_does_not_overflow() {
    let (_dir, ctx) = setup();
    std::fs::write(ctx.cwd.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    for (offset, limit) in [
        (1, u64::MAX),
        (u64::MAX, 1),
        (u64::MAX, u64::MAX),
        (0, 0),
        (2, u64::MAX),
    ] {
        let out = run(
            Tool::Read,
            json!({"path": "a.txt", "offset": offset, "limit": limit}),
            &ctx,
        )
        .await;
        // Either lines or an "offset past the end" error; never a panic.
        assert!(!out.content.is_empty(), "{offset} {limit}");
    }
    let out = run(
        Tool::Read,
        json!({"path": "a.txt", "offset": 2, "limit": u64::MAX}),
        &ctx,
    )
    .await;
    assert!(
        out.content.contains("two") && out.content.contains("three"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn a_command_with_a_nul_byte_is_an_error_not_a_panic() {
    let (_dir, ctx) = setup();
    let out = run(Tool::Bash, json!({"command": "echo a\u{0}b"}), &ctx).await;
    assert!(out.is_error, "{}", out.content);
}

#[tokio::test]
async fn search_leaves_out_hidden_files() {
    let (_dir, ctx) = setup();
    std::fs::write(ctx.cwd.join("secret.txt"), "needle").unwrap();
    std::fs::write(ctx.cwd.join("open.txt"), "needle").unwrap();
    let secret = ctx.cwd.join("secret.txt");
    let hidden = Hidden(std::sync::Arc::new(move |path: &std::path::Path| {
        path == secret
    }));
    assert!(ctx.hidden.set(hidden).is_ok());
    for (tool, input) in [
        (Tool::Grep, serde_json::json!({"pattern": "needle"})),
        (
            Tool::Grep,
            serde_json::json!({"pattern": "needle", "path": "secret.txt"}),
        ),
        (Tool::Glob, serde_json::json!({"pattern": "*.txt"})),
    ] {
        let output = run(tool, input, &ctx).await;
        assert!(!output.content.contains("secret"), "{}", output.content);
    }
}
