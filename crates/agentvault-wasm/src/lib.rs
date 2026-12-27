//! Zero-import C-ABI WebAssembly bindings for `agentvault-core`.
//!
//! Designed for `wasm32-unknown-unknown` with zero host imports (`env` / `wasi` free).
//! All inputs and outputs cross the WASM boundary as UTF-8 JSON buffers.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::slice;
use std::str::FromStr;

use agentvault_core::bm25::{recall, RecallQuery, DEFAULT_BUDGET_TOKENS};
use agentvault_core::json::JsonValue;
use agentvault_core::mcp::handle_jsonrpc;
use agentvault_core::model::{EntryStatus, HandoffInput, MemoryKind, RememberInput, Vault};
use agentvault_core::sha256::sha256_hex;
use agentvault_core::sync::{compile_sync_files, default_sync_targets};

thread_local! {
    static RESULT_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn set_result_str(s: String) {
    RESULT_BUF.with(|buf| {
        *buf.borrow_mut() = s.into_bytes();
    });
}

fn write_ok(val: JsonValue) -> i32 {
    set_result_str(val.to_string_compact());
    0
}

fn write_err(msg: impl Into<String>) -> i32 {
    let err = JsonValue::object().with("error", JsonValue::String(msg.into()));
    set_result_str(err.to_string_compact());
    1
}

unsafe fn read_input_str<'a>(ptr: *const u8, len: usize) -> Result<&'a str, String> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err("null input pointer with non-zero length".to_string());
    }
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|e| format!("invalid UTF-8 input: {}", e))
}

fn parse_vault_field(req: &JsonValue) -> Result<Vault, String> {
    match req.get("vault") {
        Some(JsonValue::String(s)) => Vault::from_json_str(s),
        Some(obj @ JsonValue::Object(_)) => Vault::from_json(obj),
        _ => Err("request missing 'vault' object or JSON string".to_string()),
    }
}

fn parse_string_map(val: Option<&JsonValue>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(JsonValue::Object(entries)) = val {
        for (k, v) in entries {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
    }
    map
}

/// Allocates `len` bytes in WASM linear memory for the host to write input data.
#[no_mangle]
pub extern "C" fn av_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::NonNull::<u8>::dangling().as_ptr();
    }
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// Frees a buffer previously allocated with `av_alloc(len)`.
///
/// # Safety
/// `ptr` and `cap` must match a previous call to `av_alloc(cap)`.
#[no_mangle]
pub unsafe extern "C" fn av_free(ptr: *mut u8, cap: usize) {
    if cap == 0 || ptr.is_null() {
        return;
    }
    unsafe {
        drop(Vec::from_raw_parts(ptr, 0, cap));
    }
}

/// Returns pointer to the last operation result buffer in WASM linear memory.
#[no_mangle]
pub extern "C" fn av_result_ptr() -> *const u8 {
    RESULT_BUF.with(|buf| buf.borrow().as_ptr())
}

/// Returns byte length of the last operation result buffer.
#[no_mangle]
pub extern "C" fn av_result_len() -> usize {
    RESULT_BUF.with(|buf| buf.borrow().len())
}

/// Computes hex-encoded SHA-256 digest of raw bytes `[ptr..ptr+len]`.
///
/// # Safety
/// `ptr` must be valid for `len` bytes when `len > 0`.
#[no_mangle]
pub unsafe extern "C" fn av_sha256_hex(ptr: *const u8, len: usize) -> i32 {
    let bytes = if len == 0 {
        &[][..]
    } else if ptr.is_null() {
        return write_err("null input pointer");
    } else {
        unsafe { slice::from_raw_parts(ptr, len) }
    };
    set_result_str(sha256_hex(bytes));
    0
}

/// Creates a new empty `Vault` JSON structure.
///
/// # Safety
/// `ptr` must be valid UTF-8 JSON for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn av_create_vault(ptr: *const u8, len: usize) -> i32 {
    let raw = match unsafe { read_input_str(ptr, len) } {
        Ok(s) => s,
        Err(e) => return write_err(e),
    };
    let req = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return write_err(e.to_string()),
    };
    let project_name = req.get_str("project_name").unwrap_or("workspace");
    let description = req.get_str("description").unwrap_or("");
    let now_iso = req
        .get_str("now_iso")
        .unwrap_or("2026-01-01T00:00:00Z");

    let vault = Vault::new(project_name, description, now_iso);
    let out = JsonValue::object()
        .with("vault", vault.to_json())
        .with("vault_json", JsonValue::String(vault.to_json_pretty()));
    write_ok(out)
}

/// Records or updates a content-addressed memory entry in `Vault`.
///
/// # Safety
/// `ptr` must be valid UTF-8 JSON for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn av_remember(ptr: *const u8, len: usize) -> i32 {
    let raw = match unsafe { read_input_str(ptr, len) } {
        Ok(s) => s,
        Err(e) => return write_err(e),
    };
    let req = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return write_err(e.to_string()),
    };
    let mut vault = match parse_vault_field(&req) {
        Ok(v) => v,
        Err(e) => return write_err(e),
    };
    let now_iso = req.get_str("now_iso").unwrap_or("2026-01-01T00:00:00Z");
    let kind_str = req.get_str("kind").unwrap_or("decision");
    let kind = match MemoryKind::from_str(kind_str) {
        Ok(k) => k,
        Err(e) => return write_err(e),
    };
    let status = match req.get_str("status") {
        Some(s) if !s.trim().is_empty() => match EntryStatus::from_str(s) {
            Ok(st) => Some(st),
            Err(e) => return write_err(e),
        },
        _ => None,
    };

    let input = RememberInput {
        kind,
        title: req.get_str("title").unwrap_or("").to_string(),
        body: req.get_str("body").unwrap_or("").to_string(),
        rationale: req.get_str("rationale").map(str::to_string),
        author_agent: req
            .get_str("author_agent")
            .unwrap_or("agent")
            .to_string(),
        tags: req.get_string_vec("tags"),
        files: req.get_string_vec("files"),
        pinned: req.get_bool("pinned"),
        status,
    };

    match vault.remember(input, now_iso) {
        Ok(outcome) => {
            let out = JsonValue::object()
                .with("created", JsonValue::Bool(outcome.created))
                .with("entry", outcome.entry.to_json())
                .with("vault", vault.to_json())
                .with("vault_json", JsonValue::String(vault.to_json_pretty()));
            write_ok(out)
        }
        Err(e) => write_err(e),
    }
}

/// Records a structured cross-agent session handoff checkpoint.
///
/// # Safety
/// `ptr` must be valid UTF-8 JSON for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn av_handoff(ptr: *const u8, len: usize) -> i32 {
    let raw = match unsafe { read_input_str(ptr, len) } {
        Ok(s) => s,
        Err(e) => return write_err(e),
    };
    let req = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return write_err(e.to_string()),
    };
    let mut vault = match parse_vault_field(&req) {
        Ok(v) => v,
        Err(e) => return write_err(e),
    };
    let now_iso = req.get_str("now_iso").unwrap_or("2026-01-01T00:00:00Z");

    let input = HandoffInput {
        author_agent: req
            .get_str("author_agent")
            .unwrap_or("agent")
            .to_string(),
        target_agent: req.get_str("target_agent").map(str::to_string),
        summary: req.get_str("summary").unwrap_or("").to_string(),
        title: req.get_str("title").map(str::to_string),
        touched_files: req.get_string_vec("touched_files"),
        blockers: req.get_string_vec("blockers"),
        next_actions: req.get_string_vec("next_actions"),
        tags: req.get_string_vec("tags"),
    };

    match vault.handoff(input, now_iso) {
        Ok(outcome) => {
            let out = JsonValue::object()
                .with("created", JsonValue::Bool(outcome.created))
                .with("entry", outcome.entry.to_json())
                .with("vault", vault.to_json())
                .with("vault_json", JsonValue::String(vault.to_json_pretty()));
            write_ok(out)
        }
        Err(e) => write_err(e),
    }
}

/// Updates the lifecycle status (`active`, `completed`, `superseded`) of an entry by ID or SHA prefix.
///
/// # Safety
/// `ptr` must be valid UTF-8 JSON for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn av_update_status(ptr: *const u8, len: usize) -> i32 {
    let raw = match unsafe { read_input_str(ptr, len) } {
        Ok(s) => s,
        Err(e) => return write_err(e),
    };
    let req = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return write_err(e.to_string()),
    };
    let mut vault = match parse_vault_field(&req) {
        Ok(v) => v,
        Err(e) => return write_err(e),
    };
    let id = match req.get_str("id") {
        Some(s) if !s.trim().is_empty() => s,
        _ => return write_err("missing entry 'id'"),
    };
    let status_str = req.get_str("status").unwrap_or("completed");
    let status = match EntryStatus::from_str(status_str) {
        Ok(st) => st,
        Err(e) => return write_err(e),
    };
    let now_iso = req.get_str("now_iso").unwrap_or("2026-01-01T00:00:00Z");

    match vault.update_status(id, status, now_iso) {
        Ok(entry) => {
            let out = JsonValue::object()
                .with("entry", entry.to_json())
                .with("vault", vault.to_json())
                .with("vault_json", JsonValue::String(vault.to_json_pretty()));
            write_ok(out)
        }
        Err(e) => write_err(e),
    }
}

/// Executes BM25 + tag + file-path relevance scoring with strict token-budget packing.
///
/// # Safety
/// `ptr` must be valid UTF-8 JSON for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn av_recall(ptr: *const u8, len: usize) -> i32 {
    let raw = match unsafe { read_input_str(ptr, len) } {
        Ok(s) => s,
        Err(e) => return write_err(e),
    };
    let req = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return write_err(e.to_string()),
    };
    let vault = match parse_vault_field(&req) {
        Ok(v) => v,
        Err(e) => return write_err(e),
    };

    let mut kinds = Vec::new();
    for ks in req.get_string_vec("kinds") {
        match MemoryKind::from_str(&ks) {
            Ok(k) => kinds.push(k),
            Err(e) => return write_err(e),
        }
    }

    let query = RecallQuery {
        query: req.get_str("query").unwrap_or("").to_string(),
        budget_tokens: req
            .get_usize("budget_tokens")
            .unwrap_or(DEFAULT_BUDGET_TOKENS),
        kinds,
        files: req.get_string_vec("files"),
        agent: req.get_str("agent").map(str::to_string),
        include_completed: req.get_bool("include_completed").unwrap_or(false),
    };

    let result = recall(&vault, &query);
    write_ok(result.to_json())
}

/// Compiles drop-in instruction files (`AGENTS.md`, `CLAUDE.md`, `.cursorrules`, `HANDOFF.md`).
///
/// # Safety
/// `ptr` must be valid UTF-8 JSON for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn av_sync(ptr: *const u8, len: usize) -> i32 {
    let raw = match unsafe { read_input_str(ptr, len) } {
        Ok(s) => s,
        Err(e) => return write_err(e),
    };
    let req = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return write_err(e.to_string()),
    };
    let vault = match parse_vault_field(&req) {
        Ok(v) => v,
        Err(e) => return write_err(e),
    };
    let raw_targets = req.get_string_vec("targets");
    let targets = if raw_targets.is_empty() {
        default_sync_targets()
    } else {
        raw_targets
    };
    let existing_files = parse_string_map(req.get("existing_files"));

    match compile_sync_files(&vault, &targets, &existing_files) {
        Ok(compiled) => {
            let mut files_obj = JsonValue::object();
            for (k, v) in compiled {
                files_obj.set(k, JsonValue::String(v));
            }
            let out = JsonValue::object()
                .with("files", files_obj)
                .with("vault_digest", JsonValue::String(vault.digest()));
            write_ok(out)
        }
        Err(e) => write_err(e),
    }
}

/// Computes `VaultStats` summary for status inspection and dashboard metrics.
///
/// # Safety
/// `ptr` must be valid UTF-8 JSON for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn av_status(ptr: *const u8, len: usize) -> i32 {
    let raw = match unsafe { read_input_str(ptr, len) } {
        Ok(s) => s,
        Err(e) => return write_err(e),
    };
    let req = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return write_err(e.to_string()),
    };
    let vault = match parse_vault_field(&req) {
        Ok(v) => v,
        Err(e) => return write_err(e),
    };
    write_ok(vault.stats().to_json())
}

/// Dispatches a single MCP JSON-RPC 2.0 request against `Vault` and returns mutations + response.
///
/// # Safety
/// `ptr` must be valid UTF-8 JSON for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn av_mcp_dispatch(ptr: *const u8, len: usize) -> i32 {
    let raw = match unsafe { read_input_str(ptr, len) } {
        Ok(s) => s,
        Err(e) => return write_err(e),
    };
    let req = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return write_err(e.to_string()),
    };
    let mut vault = match parse_vault_field(&req) {
        Ok(v) => v,
        Err(e) => return write_err(e),
    };
    let raw_request = match req.get_str("raw_request") {
        Some(s) => s,
        None => return write_err("missing 'raw_request' string"),
    };
    let now_iso = req.get_str("now_iso").unwrap_or("2026-01-01T00:00:00Z");
    let existing_sync = parse_string_map(req.get("existing_sync_files"));

    let dispatched = handle_jsonrpc(&mut vault, raw_request, now_iso, &existing_sync);

    let mut synced_obj = JsonValue::object();
    for (k, v) in dispatched.synced_files {
        synced_obj.set(k, JsonValue::String(v));
    }

    let mut out = JsonValue::object();
    out.set(
        "response_json",
        match dispatched.response_json {
            Some(s) => JsonValue::String(s),
            None => JsonValue::Null,
        },
    );
    out.set("vault_mutated", JsonValue::Bool(dispatched.vault_mutated));
    out.set("synced_files", synced_obj);
    if dispatched.vault_mutated {
        out.set("vault", vault.to_json());
        out.set("vault_json", JsonValue::String(vault.to_json_pretty()));
    }
    write_ok(out)
}
