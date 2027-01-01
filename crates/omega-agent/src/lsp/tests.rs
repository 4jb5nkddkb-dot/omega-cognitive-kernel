//! Unit tests for `v9.0` Stdio LSP Semantic Bridge framing, confinement, and fallback.

use super::*;
use serde_json::json;
use std::io::Cursor;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn lsp_frame_roundtrip_and_bounds_enforcement() {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "textDocument/definition",
        "params": { "line": 4, "character": 12 }
    });
    let mut buf = Vec::new();
    write_lsp_frame(&mut buf, &payload).expect("write frame");

    let mut cursor = Cursor::new(buf);
    let decoded = read_lsp_frame(&mut cursor)
        .expect("read frame")
        .expect("non-eof");
    assert_eq!(decoded, payload);
    assert!(read_lsp_frame(&mut cursor).expect("eof").is_none());

    // Oversized Content-Length must fail closed.
    let bad = format!("Content-Length: {}\r\n\r\n{{}}", MAX_LSP_MESSAGE_BYTES + 1);
    let mut bad_cur = Cursor::new(bad.into_bytes());
    let err = read_lsp_frame(&mut bad_cur).unwrap_err().to_string();
    assert!(err.contains("out of bounds"), "unexpected err: {err}");
}

#[test]
fn lsp_program_validation_rejects_shells_metachars_and_unlisted_binaries() {
    assert!(LspServerSpec::for_allowlisted(LspLanguage::Rust, "rust-analyzer", vec![]).is_ok());
    assert!(LspServerSpec::for_allowlisted(
        LspLanguage::Python,
        "pyright-langserver",
        vec!["--stdio".into()]
    )
    .is_ok());

    assert!(LspServerSpec::for_allowlisted(LspLanguage::Rust, "sh", vec![]).is_err());
    assert!(
        LspServerSpec::custom(LspLanguage::Rust, "bash", vec!["-c".into(), "id".into()]).is_err()
    );
    assert!(LspServerSpec::custom(LspLanguage::Rust, "rust-analyzer;whoami", vec![]).is_err());
    assert!(LspServerSpec::for_allowlisted(LspLanguage::Rust, "python3", vec![]).is_err());
    assert!(LspServerSpec::custom(LspLanguage::Python, "python3", vec!["mock.py".into()]).is_ok());
}

#[test]
fn file_uri_confinement_blocks_outside_repo_and_dot_git() {
    let root = temp_dir("omega-lsp-uri");
    let src_dir = root.join("src");
    let git_dir = root.join(".git");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&git_dir).unwrap();
    let inside = src_dir.join("lib.rs");
    let git_cfg = git_dir.join("config");
    fs::write(&inside, "pub fn alpha() {}\n").unwrap();
    fs::write(&git_cfg, "[core]\n").unwrap();

    let outside = temp_dir("omega-lsp-outside").join("secret.txt");
    fs::write(&outside, "secret").unwrap();

    let canonical_root = fs::canonicalize(&root).unwrap();
    let inside_uri = path_to_file_uri(&fs::canonicalize(&inside).unwrap());
    let git_uri = path_to_file_uri(&fs::canonicalize(&git_cfg).unwrap());
    let outside_uri = path_to_file_uri(&fs::canonicalize(&outside).unwrap());

    assert_eq!(
        file_uri_to_repo_relative(&inside_uri, &canonical_root).as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(file_uri_to_repo_relative(&git_uri, &canonical_root), None);
    assert_eq!(
        file_uri_to_repo_relative(&outside_uri, &canonical_root),
        None
    );
    assert_eq!(
        file_uri_to_repo_relative("https://example.com/lib.rs", &canonical_root),
        None
    );

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(outside.parent().unwrap());
}

#[test]
fn static_fallback_resolves_definitions_references_and_symbols_without_lsp_binary() {
    let root = temp_dir("omega-lsp-fallback");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
    fs::write(
        root.join("calc.py"),
        "def compute_total(a, b):\n    return a + b\n\nclass BillingService:\n    pass\n",
    )
    .unwrap();
    fs::write(
        root.join("main.py"),
        "from calc import compute_total\nresult = compute_total(2, 3)\n",
    )
    .unwrap();

    let handler = GitRepoHandler::new(&root).expect("handler");
    // Point at `compute_total` on line 1 (0-based), col 12 of main.py, using an invalid binary so fallback triggers.
    let missing_spec = LspServerSpec::custom(
        LspLanguage::Python,
        "definitely-nonexistent-lsp-binary-omega-test",
        vec![],
    )
    .unwrap();
    let (backend, defs) =
        lsp_query_definition(&handler, "main.py", 1, 12, Some(missing_spec.clone()))
            .expect("fallback def");
    assert_eq!(backend, LspSemanticBackend::StaticFallback);
    assert!(
        defs.iter()
            .any(|l| l.relative_path == "calc.py" && l.range.start.line == 0),
        "expected calc.py definition, got: {defs:?}"
    );

    let (ref_backend, refs) =
        lsp_query_references(&handler, "main.py", 1, 12, true, Some(missing_spec.clone()))
            .expect("fallback refs");
    assert_eq!(ref_backend, LspSemanticBackend::StaticFallback);
    assert!(refs.len() >= 2, "expected multiple refs, got: {refs:?}");

    let (sym_backend, syms) =
        lsp_query_document_symbols(&handler, "calc.py", Some(missing_spec)).expect("fallback syms");
    assert_eq!(sym_backend, LspSemanticBackend::StaticFallback);
    assert!(syms
        .iter()
        .any(|s| s.name == "compute_total" && s.kind == "function"));
    assert!(syms
        .iter()
        .any(|s| s.name == "BillingService" && s.kind == "class"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn validate_rename_identifier_blocks_invalid_names_and_apply_edits_rejects_overlap() {
    assert!(validate_rename_identifier("compute_net_total").is_ok());
    assert!(validate_rename_identifier("_internal2").is_ok());
    assert!(validate_rename_identifier("").is_err());
    assert!(validate_rename_identifier("123bad").is_err());
    assert!(validate_rename_identifier("foo;bar").is_err());
    assert!(validate_rename_identifier("foo bar").is_err());
    assert!(validate_rename_identifier("a\nb").is_err());

    // Valid non-overlapping multi-edit replacement in one line.
    let edits = vec![
        LspTextEdit {
            range: LspRange {
                start: LspPosition {
                    line: 0,
                    character: 0,
                },
                end: LspPosition {
                    line: 0,
                    character: 3,
                },
            },
            new_text: "alpha".into(),
        },
        LspTextEdit {
            range: LspRange {
                start: LspPosition {
                    line: 0,
                    character: 6,
                },
                end: LspPosition {
                    line: 0,
                    character: 9,
                },
            },
            new_text: "beta".into(),
        },
    ];
    let out = apply_text_edits_to_str("foo + foo", &edits).expect("non-overlapping");
    assert_eq!(out, "alpha + beta");

    // Overlapping edits MUST fail closed.
    let overlapping = vec![
        LspTextEdit {
            range: LspRange {
                start: LspPosition {
                    line: 0,
                    character: 0,
                },
                end: LspPosition {
                    line: 0,
                    character: 4,
                },
            },
            new_text: "x".into(),
        },
        LspTextEdit {
            range: LspRange {
                start: LspPosition {
                    line: 0,
                    character: 3,
                },
                end: LspPosition {
                    line: 0,
                    character: 6,
                },
            },
            new_text: "y".into(),
        },
    ];
    let err = apply_text_edits_to_str("abcdef", &overlapping)
        .unwrap_err()
        .to_string();
    assert!(err.contains("overlap"), "unexpected err: {err}");
}

#[test]
fn static_fallback_supports_hover_diagnostics_workspace_symbols_and_atomic_rename() {
    let root = temp_dir("omega-lsp-v10-fallback");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
    fs::write(
        root.join("math_ops.py"),
        "# Computes order subtotal.\ndef old_calc(x, y):\n    return x + y\n",
    )
    .unwrap();
    fs::write(
        root.join("app.py"),
        "from math_ops import old_calc\nval = old_calc(4, 5)\nold_calc_keep = 1\n",
    )
    .unwrap();

    let handler = GitRepoHandler::new(&root).expect("handler");
    let missing_spec = LspServerSpec::custom(
        LspLanguage::Python,
        "definitely-nonexistent-lsp-binary-omega-v10",
        vec![],
    )
    .unwrap();

    // 1. Hover fallback includes definition signature and doc comment.
    let (hover_be, hover) =
        lsp_query_hover(&handler, "app.py", 1, 8, Some(missing_spec.clone())).expect("hover");
    assert_eq!(hover_be, LspSemanticBackend::StaticFallback);
    let hover = hover.expect("hover info");
    assert!(hover.contents.contains("def old_calc(x, y):"));
    assert!(hover.contents.contains("Computes order subtotal"));

    // 2. Workspace symbols fallback finds old_calc.
    let (ws_be, syms) =
        lsp_query_workspace_symbols(&handler, "old_calc", Some(missing_spec.clone()))
            .expect("workspace symbols");
    assert_eq!(ws_be, LspSemanticBackend::StaticFallback);
    assert!(syms
        .iter()
        .any(|s| s.name == "old_calc" && s.relative_path == "math_ops.py"));

    // 3. Dry-run rename plans edits across both files without mutating disk.
    let (dry_rep, dry_snaps) = lsp_rename_symbol(
        &handler,
        "app.py",
        1,
        8,
        "compute_subtotal",
        true,
        Some(missing_spec.clone()),
    )
    .expect("dry-run rename");
    assert!(dry_rep.dry_run);
    assert!(dry_snaps.is_empty());
    assert_eq!(dry_rep.files_modified.len(), 2);
    assert!(fs::read_to_string(root.join("app.py"))
        .unwrap()
        .contains("old_calc(4, 5)"));

    // 4. Live atomic apply renames word-boundary hits only (preserves `old_calc_keep`).
    let (apply_rep, snaps) = lsp_rename_symbol(
        &handler,
        "app.py",
        1,
        8,
        "compute_subtotal",
        false,
        Some(missing_spec.clone()),
    )
    .expect("apply rename");
    assert!(!apply_rep.dry_run);
    assert_eq!(snaps.len(), 2);
    assert_eq!(apply_rep.edits_applied, 3);
    let app_after = fs::read_to_string(root.join("app.py")).unwrap();
    let ops_after = fs::read_to_string(root.join("math_ops.py")).unwrap();
    assert!(app_after.contains("from math_ops import compute_subtotal"));
    assert!(app_after.contains("val = compute_subtotal(4, 5)"));
    assert!(app_after.contains("old_calc_keep = 1"));
    assert!(ops_after.contains("def compute_subtotal(x, y):"));

    // 5. Diagnostics fallback flags git merge conflict markers cleanly.
    fs::write(
        root.join("broken.py"),
        "<<<<<<< HEAD\nx = 1\n=======\nx = 2\n>>>>>>> feat\n",
    )
    .unwrap();
    let (diag_be, diags) =
        lsp_query_diagnostics(&handler, "broken.py", Some(missing_spec)).expect("diags");
    assert_eq!(diag_be, LspSemanticBackend::StaticFallback);
    assert_eq!(diags.len(), 3);
    assert_eq!(diags[0].code.as_deref(), Some("OMEGA_MERGE_CONFLICT"));

    let _ = fs::remove_dir_all(&root);
}
