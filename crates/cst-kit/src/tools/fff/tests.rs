use std::collections::HashSet;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use pi_ai::UserContentBlock;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::diagnostics::result::inject_elapsed_ms;
use crate::diagnostics::volume_index::VolumeIdentity;

const MAX_BYTES: usize = 50 * 1024;

use super::grep_engine::{ContentMatcher, merge_and_limit_grep_rows, scan_reader_streaming};
use super::{
    FffindInput, FffindOutput, FfgrepInput, FfgrepOutput, definitions, find_paths,
    find_paths_with_details, grep_files,
};
use crate::tools::path_guard::PathGuard;

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("cst-fff-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = dir.canonicalize().unwrap();
        Self { root: canonical }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn root_str(&self) -> String {
        super::normalize_path(&self.root)
    }

    fn write(&self, rel: &str, content: &[u8]) {
        let p = self.path(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, content).unwrap();
    }

    fn guard(&self) -> PathGuard {
        PathGuard::new(&self.root).unwrap()
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn fffind_in(v: Value) -> FffindInput {
    serde_json::from_value(v).unwrap()
}

fn ffgrep_in(v: Value) -> FfgrepInput {
    serde_json::from_value(v).unwrap()
}

// ============================================================================
// V1: Independent Schemas, output_schema, structured_content, Validation Matrix
// ============================================================================

#[test]
fn v1_schema_snapshot_and_independent_fields() {
    let ws = TempWorkspace::new("v1-schema");
    let defs = definitions(ws.guard());
    assert_eq!(defs.len(), 2);

    let find_def = defs.iter().find(|d| d.name == "fffind").unwrap();
    let grep_def = defs.iter().find(|d| d.name == "ffgrep").unwrap();

    // fffind schema: required = ["path"], no context/literal/include.
    let find_params = &find_def.parameters;
    let find_req: Vec<&str> = find_params["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(find_req, vec!["path"]);
    let find_props = find_params["properties"].as_object().unwrap();
    for expected in [
        "path",
        "pattern",
        "kind",
        "ext",
        "exclude",
        "maxDepth",
        "modifiedWithinHours",
        "minSizeMiB",
        "maxSizeMiB",
        "sortBy",
        "caseSensitive",
        "limit",
        "timeoutSec",
    ] {
        assert!(
            find_props.contains_key(expected),
            "fffind schema missing property `{expected}`"
        );
    }
    assert_eq!(find_props["timeoutSec"]["type"], "integer");
    assert_eq!(find_props["timeoutSec"]["default"], 30);
    assert_eq!(find_props["timeoutSec"]["minimum"], 1);
    assert_eq!(find_props["timeoutSec"]["maximum"], 180);
    assert!(!find_req.contains(&"timeoutSec"));
    assert_eq!(fffind_in(json!({ "path": "." })).timeout_sec, 30);
    assert_eq!(
        fffind_in(json!({ "path": ".", "timeoutSec": null })).timeout_sec,
        30
    );
    for forbidden in ["context", "literal", "include"] {
        assert!(
            !find_props.contains_key(forbidden),
            "fffind schema must not expose `{forbidden}`"
        );
    }
    assert!(find_def.output_schema.is_some());

    // ffgrep schema: required = ["pattern", "path"], no kind/ext/sortBy/maxDepth/minSizeMiB.
    let grep_params = &grep_def.parameters;
    let grep_req: HashSet<&str> = grep_params["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(grep_req, HashSet::from(["pattern", "path"]));
    let grep_props = grep_params["properties"].as_object().unwrap();
    for expected in [
        "pattern",
        "path",
        "include",
        "exclude",
        "modifiedWithinHours",
        "literal",
        "caseSensitive",
        "context",
        "limit",
        "timeoutSec",
    ] {
        assert!(
            grep_props.contains_key(expected),
            "ffgrep schema missing property `{expected}`"
        );
    }
    assert_eq!(grep_props["timeoutSec"]["type"], "integer");
    assert_eq!(grep_props["timeoutSec"]["default"], 30);
    assert_eq!(grep_props["timeoutSec"]["minimum"], 1);
    assert_eq!(grep_props["timeoutSec"]["maximum"], 180);
    assert!(!grep_req.contains("timeoutSec"));
    assert_eq!(
        ffgrep_in(json!({ "pattern": "a", "path": "." })).timeout_sec,
        30
    );
    assert_eq!(
        ffgrep_in(json!({ "pattern": "a", "path": ".", "timeoutSec": null })).timeout_sec,
        30
    );
    for forbidden in [
        "kind",
        "ext",
        "maxDepth",
        "minSizeMiB",
        "maxSizeMiB",
        "sortBy",
    ] {
        assert!(
            !grep_props.contains_key(forbidden),
            "ffgrep schema must not expose `{forbidden}`"
        );
    }
    assert!(grep_def.output_schema.is_some());

    // Ensure FffindOutput and FfgrepOutput schemas round-trip cleanly.
    let find_out_schema = schemars::schema_for!(FffindOutput).to_value();
    let grep_out_schema = schemars::schema_for!(FfgrepOutput).to_value();
    assert!(find_out_schema["properties"]["root"].is_object());
    assert!(find_out_schema["properties"]["matches"].is_object());
    assert!(grep_out_schema["properties"]["root"].is_object());
    assert!(grep_out_schema["properties"]["matches"].is_object());
}

#[test]
fn v1_validation_rejects_invalid_combinations_and_boundaries() {
    let ws = TempWorkspace::new("v1-val");
    ws.write("sample.log", b"hello world\n");
    let guard = ws.guard();
    let cancel = CancellationToken::new();
    let root = ws.root_str();

    // Unknown fields rejected by deny_unknown_fields.
    assert!(serde_json::from_value::<FffindInput>(json!({"path": &root, "context": 1})).is_err());

    // timeoutSec bounds: 0 and 181 rejected; 1 and 180 accepted.
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "timeoutSec": 0})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "timeoutSec": 181})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "timeoutSec": 1})),
            &cancel
        )
        .is_ok()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "timeoutSec": 180})),
            &cancel
        )
        .is_ok()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &root, "pattern": "hello", "timeoutSec": 0})),
            &cancel
        )
        .is_err()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &root, "pattern": "hello", "timeoutSec": 181})),
            &cancel
        )
        .is_err()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &root, "pattern": "hello", "timeoutSec": 60})),
            &cancel
        )
        .is_ok()
    );
    assert!(
        serde_json::from_value::<FffindInput>(json!({"path": &root, "literal": true})).is_err()
    );
    assert!(
        serde_json::from_value::<FfgrepInput>(
            json!({"pattern": "a", "path": &root, "ext": ["log"]})
        )
        .is_err()
    );
    // Missing required path fails deserialization.
    assert!(serde_json::from_value::<FffindInput>(json!({"pattern": "sample"})).is_err());
    assert!(serde_json::from_value::<FfgrepInput>(json!({"pattern": "hello"})).is_err());

    // Empty / whitespace-only pattern rejected for fffind.
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "pattern": ""})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "pattern": "   \t "})),
            &cancel
        )
        .is_err()
    );

    // Over 4096 UTF-8 byte Chinese pattern rejected.
    let huge_cn = "中".repeat(1400); // 4200 UTF-8 bytes
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "pattern": &huge_cn})),
            &cancel
        )
        .is_err()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &root, "pattern": &huge_cn})),
            &cancel
        )
        .is_err()
    );

    // Malformed glob rejected for fffind.
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "pattern": "[unclosed"})),
            &cancel
        )
        .is_err()
    );

    // kind="dir" conflicts with ext / minSizeMiB / maxSizeMiB / sortBy="size".
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "kind": "dir", "ext": ["log"]})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "kind": "dir", "minSizeMiB": 1})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "kind": "dir", "maxSizeMiB": 5})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "kind": "dir", "sortBy": "size"})),
            &cancel
        )
        .is_err()
    );

    // `kind="dir"` + empty `ext: []` must still be rejected (P1-10).
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "kind": "dir", "ext": []})),
            &cancel
        )
        .is_err()
    );
    // `2^64 / 1048576 = 17592186044416` must be rejected cleanly instead of saturating to u64::MAX (P1-10).
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "minSizeMiB": 17_592_186_044_416.0})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "maxSizeMiB": 17_592_186_044_416.0})),
            &cancel
        )
        .is_err()
    );

    // Numeric boundaries: limit, maxDepth, modifiedWithinHours, min/maxSizeMiB, context.
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "limit": 0})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "limit": 1001})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "maxDepth": 0})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "maxDepth": 1025})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "modifiedWithinHours": 0})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "modifiedWithinHours": -1})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "minSizeMiB": 5, "maxSizeMiB": 2})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "ext": ["tar.gz"]})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &root, "ext": ["*.log"]})),
            &cancel
        )
        .is_err()
    );

    // Single-file ffgrep rejects include / exclude, fffind single-file rejects maxDepth.
    let single_file = super::normalize_path(&ws.path("sample.log"));
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &single_file, "pattern": "hello", "include": ["*.log"]})),
            &cancel
        )
        .is_err()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &single_file, "pattern": "hello", "exclude": ["*.bak"]})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &single_file, "maxDepth": 1})),
            &cancel
        )
        .is_err()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &root, "pattern": "hello", "context": 21})),
            &cancel
        )
        .is_err()
    );
    // ffgrep rejects empty pattern and newline pattern.
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &root, "pattern": ""})),
            &cancel
        )
        .is_err()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &root, "pattern": "a\nb"})),
            &cancel
        )
        .is_err()
    );
    // Explicit null optional fields accepted via serde default.
    let ok = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({
            "path": &root,
            "pattern": null,
            "kind": null,
            "ext": null,
            "limit": null
        })),
        &cancel,
    )
    .unwrap();
    assert_eq!(ok["matches"].as_array().unwrap().len(), 1);
}

#[test]
fn v1_structured_content_and_elapsed_ms_stay_consistent_under_50kib_bound() {
    let ws = TempWorkspace::new("v1-struct");
    for i in 0..160 {
        ws.write(
            &format!("deep/folder_{i:03}/{}", "a".repeat(120)),
            b"content",
        );
    }
    let guard = ws.guard();
    let cancel = CancellationToken::new();
    let (model_val, details_val) = find_paths_with_details(
        &guard,
        &ws.root,
        fffind_in(json!({"path": ws.root_str(), "limit": 1000})),
        &cancel,
    )
    .unwrap();
    let tool_res =
        crate::diagnostics::result::structured_search_result(model_val, details_val).unwrap();
    let tool_res = inject_elapsed_ms(tool_res, 42);

    assert!(tool_res.structured_content.is_some());
    let sc = tool_res.structured_content.as_ref().unwrap();
    assert_eq!(sc["elapsedMs"], 42);
    assert_eq!(tool_res.details["elapsedMs"], 42);
    assert!(tool_res.details["method"].is_string());
    assert!(sc.get("method").is_none());

    let text = match &tool_res.content[0] {
        UserContentBlock::Text(t) => t.text.as_str(),
        _ => panic!("expected text block"),
    };
    assert!(text.len() <= MAX_BYTES);
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(&parsed, sc);
    assert!(parsed["root"].is_string());
}

// ============================================================================
// V2: Path Resolution, Wildcards, UNC, `.git`/`.state` Root Rejection
// ============================================================================

#[test]
fn v2_path_rules_literal_brackets_and_forbidden_roots() {
    let ws = TempWorkspace::new("v2-path");
    ws.write("[dir]/report.txt", b"ok\n");
    ws.write(".git/config", b"[core]\n");
    ws.write(".state/secret.txt", b"secret\n");
    let guard = ws.guard();
    let cancel = CancellationToken::new();

    // Literal `[dir]` is allowed as path (not treated as glob).
    let bracket_dir = super::normalize_path(&ws.path("[dir]"));
    let res = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({"path": &bracket_dir})),
        &cancel,
    )
    .unwrap();
    assert_eq!(res["matches"].as_array().unwrap().len(), 1);
    assert!(
        res["matches"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("/[dir]/report.txt")
    );

    // Embedded `*` or `?` in path rejected.
    let embedded_star = format!("{}/*.txt", ws.root_str());
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &embedded_star})),
            &cancel
        )
        .is_err()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &embedded_star, "pattern": "ok"})),
            &cancel
        )
        .is_err()
    );
    // ffgrep rejects path="*".
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": "*", "pattern": "ok"})),
            &cancel
        )
        .is_err()
    );

    // UNC and drive-relative paths rejected on Windows.
    #[cfg(windows)]
    for bad in [r"\\server\share", "//server/share", r"\Windows", "C:foo"] {
        assert!(
            find_paths(&guard, &ws.root, fffind_in(json!({"path": bad})), &cancel).is_err(),
            "must reject {bad}"
        );
    }

    // `.git` and `.state` roots rejected.
    let git_root = super::normalize_path(&ws.path(".git"));
    let state_root = super::normalize_path(&ws.path(".state"));
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &git_root})),
            &cancel
        )
        .is_err()
    );
    assert!(
        find_paths(
            &guard,
            &ws.root,
            fffind_in(json!({"path": &state_root})),
            &cancel
        )
        .is_err()
    );
    assert!(
        grep_files(
            &guard,
            &ws.root,
            ffgrep_in(json!({"path": &git_root, "pattern": "core"})),
            &cancel
        )
        .is_err()
    );
}

// ============================================================================
// V3: fffind Filtering, Exact-With-Spaces, `.gitignore` Ignored, Sorting
// ============================================================================

#[test]
fn v3_fffind_filters_kind_ext_depth_size_sort_and_no_gitignore() {
    let ws = TempWorkspace::new("v3-find");
    ws.write(".gitignore", b"ignored_dir/\n*.mp4\n");
    ws.write("ignored_dir/X-op7418-2125331795998851072.mp4", &[1u8; 4096]);
    ws.write("sub/deep/My Video File.mp4", &[2u8; 2 * 1024 * 1024]);
    ws.write("sub/empty.log", b"");
    ws.write("sub/small.log", b"abc");
    ws.write(".git/objects/hidden.mp4", b"git-internal");
    std::fs::create_dir_all(ws.path("WeChat Files/UserA")).unwrap();

    let guard = ws.guard();
    let cancel = CancellationToken::new();
    let root = ws.root_str();

    // 1. `.gitignore` does NOT hide `.mp4` or `ignored_dir/`; `.git` IS skipped.
    let mp4s = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({"path": &root, "ext": [".MP4"]})),
        &cancel,
    )
    .unwrap();
    let paths: Vec<&str> = mp4s["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths.len(), 2);
    assert!(
        paths
            .iter()
            .any(|p| p.ends_with("X-op7418-2125331795998851072.mp4"))
    );
    assert!(paths.iter().any(|p| p.ends_with("My Video File.mp4")));
    assert!(!paths.iter().any(|p| p.contains(".git")));

    // 2. Exact filename containing spaces matches before whitespace tokenization.
    let space_hit = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({"path": &root, "pattern": "My Video File.mp4"})),
        &cancel,
    )
    .unwrap();
    assert_eq!(space_hit["matches"].as_array().unwrap().len(), 1);
    assert!(
        space_hit["matches"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("My Video File.mp4")
    );

    // 3. `kind: "dir"` returns directories with `sizeBytes: null`.
    let dirs = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({"path": &root, "pattern": "WeChat", "kind": "dir"})),
        &cancel,
    )
    .unwrap();
    let dir_rows = dirs["matches"].as_array().unwrap();
    assert!(!dir_rows.is_empty());
    assert!(
        dir_rows[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("/WeChat Files")
    );
    assert_eq!(dir_rows[0]["kind"], "dir");
    assert!(dir_rows[0]["sizeBytes"].is_null());

    // 4. `maxDepth: 1` only returns direct children.
    let shallow = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({"path": &root, "kind": "any", "maxDepth": 1})),
        &cancel,
    )
    .unwrap();
    assert!(
        shallow["matches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| !m["path"].as_str().unwrap().contains("UserA"))
    );

    // 5. `maxSizeMiB: 0` matches ONLY 0-byte files.
    let zero_only = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({"path": &root, "maxSizeMiB": 0})),
        &cancel,
    )
    .unwrap();
    let zero_rows = zero_only["matches"].as_array().unwrap();
    assert_eq!(zero_rows.len(), 1);
    assert!(
        zero_rows[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("empty.log")
    );
    assert_eq!(zero_rows[0]["sizeBytes"], 0);

    // 6. `minSizeMiB: 1` + `sortBy: "size"` returns the 2 MiB file.
    let big = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({"path": &root, "minSizeMiB": 1, "sortBy": "size"})),
        &cancel,
    )
    .unwrap();
    let big_rows = big["matches"].as_array().unwrap();
    assert_eq!(big_rows.len(), 1);
    assert_eq!(big_rows[0]["sizeBytes"], 2 * 1024 * 1024);

    // 7. `exclude` with trailing `/` prunes directory.
    let excl = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({"path": &root, "ext": ["mp4"], "exclude": ["ignored_dir/"]})),
        &cancel,
    )
    .unwrap();
    assert_eq!(excl["matches"].as_array().unwrap().len(), 1);
    assert!(
        excl["matches"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("My Video File.mp4")
    );
}

// ============================================================================
// V4: ffgrep 1-Byte Chunked Streaming, Encodings, NUL Rollback, Long Lines, Budget
// ============================================================================

#[test]
fn v4_streaming_decoder_1byte_chunks_utf8_utf16_gb18030_and_crlf() {
    let deadline = Instant::now() + Duration::from_secs(10);
    let cancel = CancellationToken::new();

    // 1. UTF-8 multi-byte (2/3/4-byte + emoji) + CRLF fed 1 byte at a time.
    let utf8_text = "前导\r\né中文🚀NEEDLE\r\n结尾\r\n";
    let matcher = ContentMatcher::build("🚀NEEDLE", true, true).unwrap();
    let budget = AtomicUsize::new(1024 * 1024);
    let out = scan_reader_streaming(
        Cursor::new(utf8_text.as_bytes()),
        "C:/test/u8.txt",
        utf8_text.len() as u64,
        &budget,
        &matcher,
        1,
        10,
        deadline,
        &cancel,
        1, // 1-byte chunk stress test!
    )
    .unwrap();
    assert!(!out.is_binary);
    let (rows, _) = merge_and_limit_grep_rows(out.rows, 10);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].line, 1);
    assert!(!rows[0].matched);
    assert_eq!(rows[1].line, 2);
    assert!(rows[1].matched);
    assert_eq!(rows[1].text, "é中文🚀NEEDLE");
    assert_eq!(rows[2].line, 3);
    assert!(!rows[2].matched);

    // 2. UTF-16 LE BOM with surrogate pair (🚀) fed 1 byte at a time.
    let mut u16le = vec![0xFFu8, 0xFEu8];
    for u in "line1\r\n日志🚀HIT\r\nline3\r\n".encode_utf16() {
        u16le.extend_from_slice(&u.to_le_bytes());
    }
    let m16 = ContentMatcher::build("🚀HIT", true, true).unwrap();
    let budget = AtomicUsize::new(1024 * 1024);
    let out = scan_reader_streaming(
        Cursor::new(&u16le),
        "C:/test/u16le.log",
        u16le.len() as u64,
        &budget,
        &m16,
        0,
        10,
        deadline,
        &cancel,
        1,
    )
    .unwrap();
    assert!(!out.is_binary);
    assert_eq!(out.rows.len(), 1);
    assert_eq!(out.rows[0].line, 2);
    assert_eq!(out.rows[0].text, "日志🚀HIT");

    // 3. UTF-16 BE BOM fed 1 byte at a time.
    let mut u16be = vec![0xFEu8, 0xFFu8];
    for u in "中文BE_HIT\n".encode_utf16() {
        u16be.extend_from_slice(&u.to_be_bytes());
    }
    let mbe = ContentMatcher::build("中文BE_HIT", true, true).unwrap();
    let budget = AtomicUsize::new(1024 * 1024);
    let out = scan_reader_streaming(
        Cursor::new(&u16be),
        "C:/test/u16be.log",
        u16be.len() as u64,
        &budget,
        &mbe,
        0,
        10,
        deadline,
        &cancel,
        1,
    )
    .unwrap();
    assert!(!out.is_binary);
    assert_eq!(out.rows.len(), 1);
    assert_eq!(out.rows[0].text, "中文BE_HIT");

    // 4. ASCII prefix followed by late GB18030 Chinese (no BOM) fed 1 byte at a time.
    let (gb_bytes, _, _) = encoding_rs::GB18030.encode("ASCII_HEADER\n错误代码：蓝屏核心\n");
    let mgb = ContentMatcher::build("蓝屏核心", true, true).unwrap();
    let budget = AtomicUsize::new(1024 * 1024);
    let out = scan_reader_streaming(
        Cursor::new(gb_bytes.as_ref()),
        "C:/test/gb.log",
        gb_bytes.len() as u64,
        &budget,
        &mgb,
        1,
        10,
        deadline,
        &cancel,
        1,
    )
    .unwrap();
    assert!(!out.is_binary);
    let (rows, _) = merge_and_limit_grep_rows(out.rows, 10);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].line, 2);
    assert!(rows[1].matched);
    assert!(rows[1].text.contains("蓝屏核心"));
}

#[test]
fn v4_streaming_long_lines_nul_rollback_budget_truncation_and_match_priority() {
    let deadline = Instant::now() + Duration::from_secs(10);
    let cancel = CancellationToken::new();

    // 1. Oversized > 8 KiB line skipped while preserving exact physical line numbers & no context bridging.
    let oversized = format!("ctx_before\n{}\nNEEDLE_AFTER\n", "x".repeat(10 * 1024));
    let m = ContentMatcher::build("NEEDLE_AFTER", true, true).unwrap();
    let budget = AtomicUsize::new(1024 * 1024);
    let out = scan_reader_streaming(
        Cursor::new(oversized.as_bytes()),
        "C:/test/long.log",
        oversized.len() as u64,
        &budget,
        &m,
        1,
        10,
        deadline,
        &cancel,
        17,
    )
    .unwrap();
    assert!(out.hit_line_limit);
    let (rows, _) = merge_and_limit_grep_rows(out.rows, 10);
    // Line 2 was dropped; before-context must NOT pull line 1 across the dropped line 2!
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].line, 3);
    assert!(rows[0].matched);

    // 2. Late-chunk NUL triggers whole-file binary rollback (even if earlier chunk matched).
    let mut late_nul = b"MATCH_EARLY\n".to_vec();
    late_nul.extend_from_slice(&[b'a'; 128]);
    late_nul.push(0);
    let m_early = ContentMatcher::build("MATCH_EARLY", true, true).unwrap();
    let budget = AtomicUsize::new(1024 * 1024);
    let out = scan_reader_streaming(
        Cursor::new(&late_nul),
        "C:/test/bin.log",
        late_nul.len() as u64,
        &budget,
        &m_early,
        0,
        10,
        deadline,
        &cancel,
        32,
    )
    .unwrap();
    assert!(out.is_binary);
    assert!(out.rows.is_empty());

    // 3. Budget truncation cuts mid-line: must NOT falsely match `$` on truncated fragment.
    let truncated_src = b"prefix_only_no_newline_here";
    let m_end = ContentMatcher::build("prefix$", false, true).unwrap();
    let small_budget = AtomicUsize::new(6); // Cuts exactly after "prefix"
    let out = scan_reader_streaming(
        Cursor::new(truncated_src.as_slice()),
        "C:/test/trunc.log",
        truncated_src.len() as u64,
        &small_budget,
        &m_end,
        0,
        10,
        deadline,
        &cancel,
        4,
    )
    .unwrap();
    assert!(out.budget_truncated);
    assert!(
        out.rows.is_empty(),
        "truncated tail must not falsely match `$`"
    );

    // 4. `limit` prioritizes `matched: true` rows over context rows when `context >= limit`.
    let lines = "ctx1\nctx2\nHIT_ONE\nctx3\nctx4\nHIT_TWO\nctx5\n";
    let m_hit = ContentMatcher::build("HIT_", true, true).unwrap();
    let budget = AtomicUsize::new(1024 * 1024);
    let out = scan_reader_streaming(
        Cursor::new(lines.as_bytes()),
        "C:/test/prio.log",
        lines.len() as u64,
        &budget,
        &m_hit,
        2,
        2, // limit = 2, context = 2 -> must keep BOTH matched lines instead of ctx1/ctx2!
        deadline,
        &cancel,
        16,
    )
    .unwrap();
    let (rows, trunc) = merge_and_limit_grep_rows(out.rows, 2);
    assert!(trunc);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.matched));
    assert_eq!(rows[0].line, 3);
    assert_eq!(rows[1].line, 6);
}

#[test]
fn v4_ffgrep_regex_default_case_insensitive_and_single_file_over_10mib() {
    let ws = TempWorkspace::new("v4-big");
    ws.write("dir/case.log", b"ErrorCode=0x1A\n");
    // Build an 11 MiB log file with a hit near the end.
    let mut big = vec![b'a'; 11 * 1024 * 1024];
    for i in (100..big.len()).step_by(101) {
        big[i] = b'\n';
    }
    big.extend_from_slice(b"\nFINAL_STREAM_HIT_999\n");
    ws.write("dir/big11m.log", &big);

    let guard = ws.guard();
    let cancel = CancellationToken::new();

    // Regex omitting caseSensitive defaults to case-insensitive even with `\S` (uppercase escape!).
    let re_res = grep_files(
        &guard,
        &ws.root,
        ffgrep_in(json!({
            "path": super::normalize_path(&ws.path("dir")),
            "pattern": r"errorcode=\S+",
            "include": ["*.log"]
        })),
        &cancel,
    )
    .unwrap();
    assert_eq!(re_res["matches"].as_array().unwrap().len(), 1);
    assert_eq!(re_res["skippedLargeFiles"], 1);
    assert_eq!(re_res["skipped"], 0);

    // Direct single-file ffgrep streams through the 11 MiB file and finds the trailing hit!
    let single_res = grep_files(
        &guard,
        &ws.root,
        ffgrep_in(json!({
            "path": super::normalize_path(&ws.path("dir/big11m.log")),
            "pattern": "FINAL_STREAM_HIT_999",
            "literal": true
        })),
        &cancel,
    )
    .unwrap();
    let matches = single_res["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert!(
        matches[0]["text"]
            .as_str()
            .unwrap()
            .contains("FINAL_STREAM_HIT_999")
    );
    assert_eq!(single_res["truncated"], false);
}

// ============================================================================
// V5: Non-Leaking Policy Denials & Approved Top-K Invariant
// ============================================================================

#[test]
fn v5_policy_denied_entries_never_leak_counts_or_displace_legitimate_limit() {
    let ws = TempWorkspace::new("v5-sec");
    ws.write("data/config/auth.json", b"TOP_SECRET_KEY");
    ws.write(".state/hidden_target.txt", b"TOP_SECRET_KEY");
    // Hard link alias to credential with a high-priority exact-match name!
    std::fs::hard_link(ws.path("data/config/auth.json"), ws.path("target.txt")).unwrap();
    ws.write("sub/target.txt", b"PUBLIC_OK");

    let guard = ws.guard();
    let cancel = CancellationToken::new();

    // Ask for limit=1 matching "target.txt":
    // The root-level hard-link `target.txt` has a HIGHER relevance score than `sub/target.txt`,
    // yet it MUST be rejected without displacing `sub/target.txt`, and `skipped`/`truncated` MUST stay 0/false!
    let res = find_paths(
        &guard,
        &ws.root,
        fffind_in(json!({
            "path": ws.root_str(),
            "pattern": "target.txt",
            "limit": 1
        })),
        &cancel,
    )
    .unwrap();
    let matches = res["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert!(
        matches[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("/sub/target.txt")
    );
    assert_eq!(
        res["skipped"], 0,
        "policy denials must never increment skipped"
    );
    assert_eq!(
        res["truncated"], false,
        "policy denials must never cause false truncation"
    );

    // Same non-leaking check for ffgrep.
    let gres = grep_files(
        &guard,
        &ws.root,
        ffgrep_in(json!({
            "path": ws.root_str(),
            "pattern": "TOP_SECRET_KEY",
            "literal": true
        })),
        &cancel,
    )
    .unwrap();
    assert!(gres["matches"].as_array().unwrap().is_empty());
    assert_eq!(
        gres["skipped"], 0,
        "ffgrep policy denials must never increment skipped"
    );
}

// ============================================================================
// Unified Read-Only Storage Engine (`storage/`) Offline Unit Tests
// ============================================================================

fn build_usn_v2_record(
    major: u16,
    file_ref: u64,
    parent_ref: u64,
    usn: i64,
    reason: u32,
    attrs: u32,
    name: &str,
) -> Vec<u8> {
    let utf16: Vec<u16> = name.encode_utf16().collect();
    let name_bytes = utf16.len() * 2;
    let raw_len = 60 + name_bytes;
    let rec_len = (raw_len + 7) & !7;
    let mut out = vec![0u8; rec_len];
    out[0..4].copy_from_slice(&(rec_len as u32).to_le_bytes());
    out[4..6].copy_from_slice(&major.to_le_bytes());
    out[8..16].copy_from_slice(&file_ref.to_le_bytes());
    out[16..24].copy_from_slice(&parent_ref.to_le_bytes());
    out[24..32].copy_from_slice(&usn.to_le_bytes());
    out[40..44].copy_from_slice(&reason.to_le_bytes());
    out[52..56].copy_from_slice(&attrs.to_le_bytes());
    out[56..58].copy_from_slice(&(name_bytes as u16).to_le_bytes());
    out[58..60].copy_from_slice(&60u16.to_le_bytes());
    for (i, unit) in utf16.into_iter().enumerate() {
        out[60 + i * 2..62 + i * 2].copy_from_slice(&unit.to_le_bytes());
    }
    out
}

fn make_dummy_snapshot(
    drive: &str,
    est_bytes: usize,
) -> std::sync::Arc<crate::storage::mft_snapshot::VolumeSnapshot> {
    use crate::storage::fast_u64_map_with_capacity;
    use crate::storage::mft_snapshot::{
        DIR_FLAG_REACHABLE, FlatDirNode, FullFileSnapshot, SnapshotPayload, SnapshotQuality,
        VolumeSnapshot,
    };

    let root_ref = (5u64 << 48) | 5;
    let mut ref_to_dir = fast_u64_map_with_capacity(4);
    ref_to_dir.insert(root_ref, 0);
    let full = FullFileSnapshot {
        root_dir_id: 0,
        files: Vec::new(),
        dirs: vec![FlatDirNode {
            file_ref: root_ref,
            subtree_bytes: 0,
            parent_dir: 0,
            name_off: 0,
            name_len: 0,
            depth: 0,
            flags: DIR_FLAG_REACHABLE,
            _pad: 0,
        }],
        extra_links: Vec::new(),
        name_arena: Vec::new(),
        ref_to_dir,
        cloud_local_bytes: fast_u64_map_with_capacity(0),
        hardlink_file_refs: fast_u64_map_with_capacity(0),
        hardlink_winner_dir: fast_u64_map_with_capacity(0),
        dir_mtimes: vec![0],
    };
    std::sync::Arc::new(VolumeSnapshot {
        drive_upper: drive.to_ascii_uppercase(),
        identity: VolumeIdentity {
            serial: drive.bytes().next().unwrap_or(b'C') as u32,
            filesystem: "NTFS".into(),
            root_created: 100,
            volume_guid: None,
        },
        built_at: Instant::now(),
        used_bytes_at_build: Some(200 * 1024 * 1024 * 1024),
        usn_anchor: None,
        quality: SnapshotQuality::default(),
        estimated_bytes: est_bytes,
        payload: SnapshotPayload::Full(full),
    })
}

#[test]
fn storage_usn_v2_parser_rejects_v3_and_handles_cumulative_close_overlay() {
    use crate::storage::freshness::{
        USN_REASON_CLOSE, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
        USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME, UsnProbeError,
        extract_overlay_candidates, parse_usn_v2_buffer,
    };

    // Valid buffer with cumulative `RENAME_OLD | RENAME_NEW | CLOSE` record plus create and delete.
    let mut buf = Vec::new();
    buf.extend_from_slice(&500i64.to_le_bytes());
    buf.extend_from_slice(&build_usn_v2_record(
        2,
        (1u64 << 48) | 100,
        (5u64 << 48) | 5,
        100,
        USN_REASON_RENAME_OLD_NAME | USN_REASON_RENAME_NEW_NAME | USN_REASON_CLOSE,
        0x20,
        "crash_final.dmp",
    ));
    buf.extend_from_slice(&build_usn_v2_record(
        2,
        (1u64 << 48) | 101,
        (5u64 << 48) | 5,
        200,
        USN_REASON_FILE_CREATE | USN_REASON_CLOSE,
        0x20,
        "new_report.log",
    ));
    buf.extend_from_slice(&build_usn_v2_record(
        2,
        (1u64 << 48) | 102,
        (5u64 << 48) | 5,
        300,
        USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE | USN_REASON_CLOSE,
        0x20,
        "ephemeral.tmp",
    ));

    let (next_usn, records) = parse_usn_v2_buffer(&buf).expect("valid USN V2 stream");
    assert_eq!(next_usn, 500);
    assert_eq!(records.len(), 3);

    let overlay = extract_overlay_candidates(&records);
    assert_eq!(
        overlay.len(),
        2,
        "deleted file must be excluded from overlay"
    );
    assert_eq!(overlay[0].name, "crash_final.dmp");
    assert_eq!(overlay[1].name, "new_report.log");

    // USN V3 record must be rejected cleanly with `UnsupportedVersion`.
    let mut v3_buf = Vec::new();
    v3_buf.extend_from_slice(&600i64.to_le_bytes());
    v3_buf.extend_from_slice(&build_usn_v2_record(
        3,
        1,
        5,
        10,
        USN_REASON_FILE_CREATE,
        0x20,
        "v3.bin",
    ));
    assert_eq!(
        parse_usn_v2_buffer(&v3_buf),
        Err(UsnProbeError::UnsupportedVersion)
    );
}

#[test]
fn storage_volume_used_bytes_drift_gate_catches_64mib_change() {
    use crate::storage::freshness::{MAX_USED_BYTES_DRIFT, used_bytes_drifted};

    let base = 220 * 1024 * 1024 * 1024u64;
    assert!(!used_bytes_drifted(Some(base), Some(base)));
    assert!(!used_bytes_drifted(
        Some(base),
        Some(base + MAX_USED_BYTES_DRIFT - 1)
    ));
    assert!(used_bytes_drifted(
        Some(base),
        Some(base + MAX_USED_BYTES_DRIFT)
    ));
    // Deleting a single 20 GB file triggers immediate invalidation regardless of USN event count.
    assert!(used_bytes_drifted(
        Some(base),
        Some(base - 20 * 1024 * 1024 * 1024)
    ));
    assert!(!used_bytes_drifted(None, Some(base)));
}

#[test]
fn storage_snapshot_cache_enforces_2_volume_lru_and_idle_eviction() {
    use crate::storage::cache::StorageSnapshotCache;

    let cache = StorageSnapshotCache::with_limits(2, Duration::from_millis(40));
    cache.insert_for_test(make_dummy_snapshot("C:", 96 * 1024 * 1024));
    std::thread::sleep(Duration::from_millis(5));
    cache.insert_for_test(make_dummy_snapshot("D:", 24 * 1024 * 1024));
    assert_eq!(cache.cached_drives(), vec!["C:", "D:"]);
    assert_eq!(cache.cached_estimated_bytes(), 120 * 1024 * 1024);

    // Adding E: must evict oldest (C:), keeping only 2 volumes.
    std::thread::sleep(Duration::from_millis(5));
    cache.insert_for_test(make_dummy_snapshot("E:", 32 * 1024 * 1024));
    assert_eq!(cache.cached_drives(), vec!["D:", "E:"]);
    assert_eq!(cache.cached_estimated_bytes(), 56 * 1024 * 1024);

    // Waiting past idle TTL evicts all remaining snapshots cleanly to 0 bytes.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(cache.evict_idle_now(), 0);
    assert_eq!(cache.cached_estimated_bytes(), 0);
}

#[test]
fn storage_ls_acl_isolation_skips_access_denied_child_without_whole_volume_fallback() {
    use crate::storage::volume::{DirAclCheck, filter_ls_slots_by_acl};

    let mut results = vec![
        Some(("dir", 1000)),
        Some(("dir", 2000)),
        Some(("dir", 3000)),
    ];
    let (kept, incomplete) = filter_ls_slots_by_acl(
        DirAclCheck::Allowed,
        vec![(0, 10), (1, 10), (2, 12)],
        &mut results,
        |slot, _| {
            if slot == 1 {
                DirAclCheck::AccessDenied
            } else {
                DirAclCheck::Allowed
            }
        },
    )
    .expect("AccessDenied on one child must keep accessible siblings on native-index");
    assert!(incomplete);
    assert_eq!(kept, vec![(0, 10), (2, 12)]);
    assert_eq!(
        results,
        vec![Some(("dir", 1000)), None, Some(("dir", 3000))]
    );

    let mut mismatch_results = vec![Some(("dir", 1000)), Some(("dir", 2000))];
    assert!(
        filter_ls_slots_by_acl(
            DirAclCheck::Allowed,
            vec![(0, 10), (1, 11)],
            &mut mismatch_results,
            |_, did| if did == 11 {
                DirAclCheck::Mismatch
            } else {
                DirAclCheck::Allowed
            },
        )
        .is_none()
    );

    let mut target_denied_results = vec![Some(("dir", 1000))];
    assert!(
        filter_ls_slots_by_acl(
            DirAclCheck::AccessDenied,
            vec![(0, 10)],
            &mut target_denied_results,
            |_, _| DirAclCheck::Allowed,
        )
        .is_none()
    );
}
