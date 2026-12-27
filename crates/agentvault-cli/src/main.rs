//! `agentvault` Native CLI, embedded HTTP Dashboard server, and stdio JSON-RPC 2.0 MCP server.
//! Pure Rust (`std` only, zero external crates).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use agentvault_core::bm25::{recall, RecallQuery, DEFAULT_BUDGET_TOKENS};
use agentvault_core::json::JsonValue;
use agentvault_core::mcp::handle_jsonrpc;
use agentvault_core::model::{
    unix_secs_to_iso8601, EntryStatus, HandoffInput, MemoryKind, RememberInput, Vault,
};
use agentvault_core::sync::{compile_sync_files, default_sync_targets};

const DASHBOARD_HTML: &str = include_str!("../../../web/index.html");
const VAULT_DIR_NAME: &str = ".agentvault";
const VAULT_FILE_NAME: &str = "vault.json";

fn now_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    unix_secs_to_iso8601(secs)
}

fn vault_file_path(root: &Path) -> PathBuf {
    root.join(VAULT_DIR_NAME).join(VAULT_FILE_NAME)
}

fn infer_project_name(root: &Path) -> String {
    root.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("workspace")
        .to_string()
}

fn load_or_create_vault(root: &Path) -> Result<Vault, String> {
    let path = vault_file_path(root);
    if path.exists() {
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed reading {}: {}", path.display(), e))?;
        Vault::from_json_str(&raw)
    } else {
        Ok(Vault::new(infer_project_name(root), "", &now_iso8601()))
    }
}

fn save_vault_atomic(root: &Path, vault: &Vault) -> Result<PathBuf, String> {
    let dir = root.join(VAULT_DIR_NAME);
    fs::create_dir_all(&dir)
        .map_err(|e| format!("failed creating {}: {}", dir.display(), e))?;
    let target = dir.join(VAULT_FILE_NAME);
    let tmp = dir.join("vault.json.tmp");
    let pretty = vault.to_json_pretty();
    fs::write(&tmp, pretty.as_bytes())
        .map_err(|e| format!("failed writing {}: {}", tmp.display(), e))?;
    if target.exists() {
        let _ = fs::remove_file(&target);
    }
    fs::rename(&tmp, &target)
        .map_err(|e| format!("failed finalizing {}: {}", target.display(), e))?;
    Ok(target)
}

fn read_existing_sync_files(root: &Path, targets: &[String]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for t in targets {
        let p = root.join(t);
        if let Ok(content) = fs::read_to_string(&p) {
            out.insert(t.clone(), content);
        }
    }
    out
}

fn write_synced_files(root: &Path, files: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
    let mut written = Vec::new();
    for (rel, content) in files {
        let path = root.join(rel);
        fs::write(&path, content.as_bytes())
            .map_err(|e| format!("failed writing {}: {}", path.display(), e))?;
        written.push(rel.clone());
    }
    Ok(written)
}

fn print_help() {
    println!(
        "\
AgentVault v0.1.0 — Cross-Agent Shared Memory, BM25 Recall & Session Handoff Hub

USAGE:
  agentvault <COMMAND> [OPTIONS]

COMMANDS:
  init        Initialize .agentvault/vault.json in a project directory
  remember    Record a content-addressed decision, pitfall, rule, or task
  handoff     Record a cross-agent session handoff checkpoint & sync docs
  recall      Query shared memory with BM25 + file boosting under a token budget
  sync        Compile AGENTS.md, CLAUDE.md, .cursorrules, and HANDOFF.md
  status      Show vault statistics, active blockers, or update entry status
  serve       Launch the local dark-mode AgentVault web dashboard
  mcp         Run the stdio JSON-RPC 2.0 Model Context Protocol (MCP) server

GLOBAL OPTIONS:
  --dir <PATH>   Workspace root directory (defaults to current working directory)
  --json         Emit machine-readable JSON output
  -h, --help     Print help information
  -V, --version  Print version"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" || args[0] == "help" {
        print_help();
        return ExitCode::SUCCESS;
    }
    if args[0] == "-V" || args[0] == "--version" {
        println!("agentvault 0.1.0");
        return ExitCode::SUCCESS;
    }

    let cmd = args[0].as_str();
    let rest = &args[1..];

    let result = match cmd {
        "init" => cmd_init(rest),
        "remember" => cmd_remember(rest),
        "handoff" => cmd_handoff(rest),
        "recall" => cmd_recall(rest),
        "sync" => cmd_sync(rest),
        "status" => cmd_status(rest),
        "serve" => cmd_serve(rest),
        "mcp" => cmd_mcp(rest),
        other => Err(format!("unknown command '{}'. Run `agentvault --help`.", other)),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {}", e);
            ExitCode::from(1)
        }
    }
}

fn extract_root_dir(args: &[String]) -> Result<PathBuf, String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--dir" || args[i] == "-C" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "--dir requires a directory path".to_string())?;
            return Ok(PathBuf::from(val));
        }
        i += 1;
    }
    env::current_dir().map_err(|e| format!("failed resolving current directory: {}", e))
}

fn split_csv_or_push(dest: &mut Vec<String>, val: &str) {
    for item in val.split(',') {
        let t = item.trim();
        if !t.is_empty() {
            dest.push(t.to_string());
        }
    }
}

fn cmd_init(args: &[String]) -> Result<(), String> {
    let root = extract_root_dir(args)?;
    let mut name: Option<String> = None;
    let mut description = String::new();
    let mut force = false;
    let mut do_sync = false;
    let mut json_out = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" | "-C" => i += 1,
            "--name" | "-n" => {
                i += 1;
                name = Some(
                    args.get(i)
                        .ok_or_else(|| "--name requires a value".to_string())?
                        .clone(),
                );
            }
            "--description" | "-d" => {
                i += 1;
                description = args
                    .get(i)
                    .ok_or_else(|| "--description requires a value".to_string())?
                    .clone();
            }
            "--force" => force = true,
            "--sync" => do_sync = true,
            "--json" => json_out = true,
            other => return Err(format!("unknown option '{}' for `init`", other)),
        }
        i += 1;
    }

    fs::create_dir_all(&root)
        .map_err(|e| format!("failed creating workspace {}: {}", root.display(), e))?;
    let vpath = vault_file_path(&root);
    let now = now_iso8601();

    let vault = if vpath.exists() && !force {
        load_or_create_vault(&root)?
    } else {
        let proj = name.unwrap_or_else(|| infer_project_name(&root));
        let v = Vault::new(proj, description, &now);
        save_vault_atomic(&root, &v)?;
        v
    };

    let mut synced = Vec::new();
    if do_sync {
        let targets = default_sync_targets();
        let existing = read_existing_sync_files(&root, &targets);
        let compiled = compile_sync_files(&vault, &targets, &existing)?;
        synced = write_synced_files(&root, &compiled)?;
    }

    if json_out {
        let out = JsonValue::object()
            .with("project_name", JsonValue::String(vault.project_name.clone()))
            .with("vault_path", JsonValue::String(vpath.to_string_lossy().to_string()))
            .with("synced_files", JsonValue::str_array(&synced));
        println!("{}", out.to_string_pretty().trim_end());
    } else {
        println!(
            "Initialized AgentVault `{}` at {}",
            vault.project_name,
            vpath.display()
        );
        if !synced.is_empty() {
            println!("Synced instruction files: {}", synced.join(", "));
        }
    }
    Ok(())
}

fn cmd_remember(args: &[String]) -> Result<(), String> {
    let root = extract_root_dir(args)?;
    let mut kind_str = "decision".to_string();
    let mut title = String::new();
    let mut body = String::new();
    let mut rationale: Option<String> = None;
    let mut author_agent = "cli".to_string();
    let mut tags = Vec::new();
    let mut files = Vec::new();
    let mut pinned: Option<bool> = None;
    let mut do_sync = false;
    let mut json_out = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" | "-C" => i += 1,
            "--kind" | "-k" => {
                i += 1;
                kind_str = args
                    .get(i)
                    .ok_or_else(|| "--kind requires a value".to_string())?
                    .clone();
            }
            "--title" | "-t" => {
                i += 1;
                title = args
                    .get(i)
                    .ok_or_else(|| "--title requires a value".to_string())?
                    .clone();
            }
            "--body" | "-b" => {
                i += 1;
                body = args
                    .get(i)
                    .ok_or_else(|| "--body requires a value".to_string())?
                    .clone();
            }
            "--rationale" | "-r" => {
                i += 1;
                rationale = Some(
                    args.get(i)
                        .ok_or_else(|| "--rationale requires a value".to_string())?
                        .clone(),
                );
            }
            "--agent" | "--author" | "-a" => {
                i += 1;
                author_agent = args
                    .get(i)
                    .ok_or_else(|| "--agent requires a value".to_string())?
                    .clone();
            }
            "--tags" | "--tag" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--tags requires a value".to_string())?;
                split_csv_or_push(&mut tags, v);
            }
            "--files" | "--file" | "-f" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--files requires a value".to_string())?;
                split_csv_or_push(&mut files, v);
            }
            "--pin" | "--pinned" => pinned = Some(true),
            "--sync" => do_sync = true,
            "--json" => json_out = true,
            other if !other.starts_with('-') && title.is_empty() => {
                title = other.to_string();
            }
            other => return Err(format!("unknown option '{}' for `remember`", other)),
        }
        i += 1;
    }

    let kind = MemoryKind::from_str(&kind_str)?;
    let mut vault = load_or_create_vault(&root)?;
    let now = now_iso8601();
    let outcome = vault.remember(
        RememberInput {
            kind,
            title,
            body,
            rationale,
            author_agent,
            tags,
            files,
            pinned,
            status: None,
        },
        &now,
    )?;
    save_vault_atomic(&root, &vault)?;

    let mut synced = Vec::new();
    if do_sync {
        let targets = default_sync_targets();
        let existing = read_existing_sync_files(&root, &targets);
        let compiled = compile_sync_files(&vault, &targets, &existing)?;
        synced = write_synced_files(&root, &compiled)?;
    }

    if json_out {
        let out = JsonValue::object()
            .with("created", JsonValue::Bool(outcome.created))
            .with("entry", outcome.entry.to_json())
            .with("synced_files", JsonValue::str_array(&synced));
        println!("{}", out.to_string_pretty().trim_end());
    } else {
        let action = if outcome.created { "Recorded" } else { "Updated" };
        println!(
            "{} {} `{}` (sha256: {}) — {}",
            action,
            outcome.entry.kind,
            outcome.entry.id,
            &outcome.entry.sha256[..12],
            outcome.entry.title
        );
        if !synced.is_empty() {
            println!("Synced: {}", synced.join(", "));
        }
    }
    Ok(())
}

fn cmd_handoff(args: &[String]) -> Result<(), String> {
    let root = extract_root_dir(args)?;
    let mut author_agent = "cli".to_string();
    let mut target_agent: Option<String> = None;
    let mut summary = String::new();
    let mut title: Option<String> = None;
    let mut touched_files = Vec::new();
    let mut blockers = Vec::new();
    let mut next_actions = Vec::new();
    let mut tags = Vec::new();
    let mut auto_sync = true;
    let mut json_out = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" | "-C" => i += 1,
            "--from" | "--agent" | "--author" => {
                i += 1;
                author_agent = args
                    .get(i)
                    .ok_or_else(|| "--from requires an agent name".to_string())?
                    .clone();
            }
            "--to" | "--target" => {
                i += 1;
                target_agent = Some(
                    args.get(i)
                        .ok_or_else(|| "--to requires a target agent name".to_string())?
                        .clone(),
                );
            }
            "--summary" | "-s" => {
                i += 1;
                summary = args
                    .get(i)
                    .ok_or_else(|| "--summary requires text".to_string())?
                    .clone();
            }
            "--title" | "-t" => {
                i += 1;
                title = Some(
                    args.get(i)
                        .ok_or_else(|| "--title requires text".to_string())?
                        .clone(),
                );
            }
            "--files" | "--file" | "-f" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--files requires paths".to_string())?;
                split_csv_or_push(&mut touched_files, v);
            }
            "--blocker" | "--blockers" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--blocker requires text".to_string())?;
                blockers.push(v.clone());
            }
            "--next" | "--next-action" | "--next-actions" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--next requires text".to_string())?;
                next_actions.push(v.clone());
            }
            "--tags" | "--tag" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--tags requires values".to_string())?;
                split_csv_or_push(&mut tags, v);
            }
            "--no-sync" => auto_sync = false,
            "--sync" => auto_sync = true,
            "--json" => json_out = true,
            other if !other.starts_with('-') && summary.is_empty() => {
                summary = other.to_string();
            }
            other => return Err(format!("unknown option '{}' for `handoff`", other)),
        }
        i += 1;
    }

    let mut vault = load_or_create_vault(&root)?;
    let now = now_iso8601();
    let outcome = vault.handoff(
        HandoffInput {
            author_agent,
            target_agent,
            summary,
            title,
            touched_files,
            blockers,
            next_actions,
            tags,
        },
        &now,
    )?;
    save_vault_atomic(&root, &vault)?;

    let mut synced = Vec::new();
    if auto_sync {
        let targets = default_sync_targets();
        let existing = read_existing_sync_files(&root, &targets);
        let compiled = compile_sync_files(&vault, &targets, &existing)?;
        synced = write_synced_files(&root, &compiled)?;
    }

    if json_out {
        let out = JsonValue::object()
            .with("created", JsonValue::Bool(outcome.created))
            .with("entry", outcome.entry.to_json())
            .with("synced_files", JsonValue::str_array(&synced));
        println!("{}", out.to_string_pretty().trim_end());
    } else {
        println!(
            "Recorded session handoff `{}` by `{}`",
            outcome.entry.id, outcome.entry.author_agent
        );
        if !synced.is_empty() {
            println!("Synced: {}", synced.join(", "));
        }
    }
    Ok(())
}

fn cmd_recall(args: &[String]) -> Result<(), String> {
    let root = extract_root_dir(args)?;
    let mut query_parts = Vec::new();
    let mut budget_tokens = DEFAULT_BUDGET_TOKENS;
    let mut kinds = Vec::new();
    let mut files = Vec::new();
    let mut agent: Option<String> = None;
    let mut include_completed = false;
    let mut json_out = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" | "-C" => i += 1,
            "--query" | "-q" => {
                i += 1;
                query_parts.push(
                    args.get(i)
                        .ok_or_else(|| "--query requires text".to_string())?
                        .clone(),
                );
            }
            "--budget" | "-b" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--budget requires an integer".to_string())?;
                budget_tokens = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid token budget '{}'", raw))?;
            }
            "--kind" | "--kinds" | "-k" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--kind requires a value".to_string())?;
                for part in raw.split(',') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        kinds.push(MemoryKind::from_str(trimmed)?);
                    }
                }
            }
            "--files" | "--file" | "-f" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--files requires paths".to_string())?;
                split_csv_or_push(&mut files, raw);
            }
            "--agent" | "-a" => {
                i += 1;
                agent = Some(
                    args.get(i)
                        .ok_or_else(|| "--agent requires a name".to_string())?
                        .clone(),
                );
            }
            "--include-completed" => include_completed = true,
            "--json" => json_out = true,
            other if !other.starts_with('-') => query_parts.push(other.to_string()),
            other => return Err(format!("unknown option '{}' for `recall`", other)),
        }
        i += 1;
    }

    let vault = load_or_create_vault(&root)?;
    let res = recall(
        &vault,
        &RecallQuery {
            query: query_parts.join(" "),
            budget_tokens,
            kinds,
            files,
            agent,
            include_completed,
        },
    );

    if json_out {
        println!("{}", res.to_json().to_string_pretty().trim_end());
    } else if res.hits.is_empty() {
        println!(
            "No matching memories in `{}` within budget {} tokens.",
            vault.project_name, res.budget_tokens
        );
    } else {
        print!("{}", res.rendered_context);
        println!(
            "_Budget: {}/{} tokens ({} packed, {} omitted)_",
            res.used_tokens,
            res.budget_tokens,
            res.hits.len(),
            res.omitted_due_to_budget
        );
    }
    Ok(())
}

fn cmd_sync(args: &[String]) -> Result<(), String> {
    let root = extract_root_dir(args)?;
    let mut targets = Vec::new();
    let mut json_out = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" | "-C" => i += 1,
            "--targets" | "--target" | "-t" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--targets requires filenames".to_string())?;
                split_csv_or_push(&mut targets, v);
            }
            "--json" => json_out = true,
            other => return Err(format!("unknown option '{}' for `sync`", other)),
        }
        i += 1;
    }

    let vault = load_or_create_vault(&root)?;
    let actual_targets = if targets.is_empty() {
        default_sync_targets()
    } else {
        targets
    };
    let existing = read_existing_sync_files(&root, &actual_targets);
    let compiled = compile_sync_files(&vault, &actual_targets, &existing)?;
    let written = write_synced_files(&root, &compiled)?;

    if json_out {
        let out = JsonValue::object()
            .with("files", JsonValue::str_array(&written))
            .with("vault_digest", JsonValue::String(vault.digest()));
        println!("{}", out.to_string_pretty().trim_end());
    } else {
        println!(
            "Synced {} cross-agent instruction files: {}",
            written.len(),
            written.join(", ")
        );
    }
    Ok(())
}

fn cmd_status(args: &[String]) -> Result<(), String> {
    let root = extract_root_dir(args)?;
    let mut json_out = false;
    let mut complete_id: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" | "-C" => i += 1,
            "--json" => json_out = true,
            "--complete" => {
                i += 1;
                complete_id = Some(
                    args.get(i)
                        .ok_or_else(|| "--complete requires an entry ID".to_string())?
                        .clone(),
                );
            }
            other => return Err(format!("unknown option '{}' for `status`", other)),
        }
        i += 1;
    }

    let mut vault = load_or_create_vault(&root)?;
    if let Some(id) = complete_id {
        let updated = vault.update_status(&id, EntryStatus::Completed, &now_iso8601())?;
        save_vault_atomic(&root, &vault)?;
        if !json_out {
            println!("Marked `{}` as completed.", updated.id);
        }
    }

    let stats = vault.stats();
    if json_out {
        println!("{}", stats.to_json().to_string_pretty().trim_end());
    } else {
        println!(
            "AgentVault `{}` (digest: {})",
            stats.project_name,
            &stats.vault_digest[..12]
        );
        println!(
            "Entries: {} active / {} total (~{} tokens)",
            stats.active_entries, stats.total_entries, stats.total_active_tokens
        );
        let kinds_summary: Vec<String> = stats
            .counts_by_kind
            .iter()
            .map(|(k, v)| format!("{}: {}", k, v))
            .collect();
        println!("By Kind:  {}", kinds_summary.join(" | "));
        if !stats.counts_by_agent.is_empty() {
            let agents_summary: Vec<String> = stats
                .counts_by_agent
                .iter()
                .map(|(k, v)| format!("{}: {}", k, v))
                .collect();
            println!("By Agent: {}", agents_summary.join(" | "));
        }
        if let Some(h) = &stats.latest_handoff {
            println!(
                "Latest Handoff: `{}` ({}{}) — {}",
                h.id,
                h.author_agent,
                h.target_agent
                    .as_ref()
                    .map(|t| format!(" -> {}", t))
                    .unwrap_or_default(),
                h.body
            );
        }
    }
    Ok(())
}

fn cmd_mcp(args: &[String]) -> Result<(), String> {
    let root = extract_root_dir(args)?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    loop {
        let mut first_line = String::new();
        let n = reader
            .read_line(&mut first_line)
            .map_err(|e| format!("stdin read error: {}", e))?;
        if n == 0 {
            break; // EOF
        }
        let trimmed = first_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Support both newline-delimited JSON-RPC (MCP 2024-11-05+) and Content-Length framing
        let (raw_json, use_content_length) =
            if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                let content_len: usize = rest
                    .trim()
                    .parse()
                    .map_err(|_| "invalid Content-Length header".to_string())?;
                loop {
                    let mut hdr = String::new();
                    reader
                        .read_line(&mut hdr)
                        .map_err(|e| format!("header read error: {}", e))?;
                    if hdr.trim().is_empty() {
                        break;
                    }
                }
                let mut buf = vec![0u8; content_len];
                reader
                    .read_exact(&mut buf)
                    .map_err(|e| format!("body read error: {}", e))?;
                let body = String::from_utf8(buf)
                    .map_err(|e| format!("invalid UTF-8 JSON-RPC payload: {}", e))?;
                (body, true)
            } else {
                (trimmed.to_string(), false)
            };

        let mut vault = load_or_create_vault(&root)?;
        let targets = default_sync_targets();
        let existing_sync = read_existing_sync_files(&root, &targets);
        let out = handle_jsonrpc(&mut vault, &raw_json, &now_iso8601(), &existing_sync);

        if out.vault_mutated {
            save_vault_atomic(&root, &vault)?;
        }
        if !out.synced_files.is_empty() {
            write_synced_files(&root, &out.synced_files)?;
        }
        if let Some(resp) = out.response_json {
            if use_content_length {
                write!(writer, "Content-Length: {}\r\n\r\n{}", resp.len(), resp)
                    .map_err(|e| format!("stdout write error: {}", e))?;
            } else {
                writeln!(writer, "{}", resp)
                    .map_err(|e| format!("stdout write error: {}", e))?;
            }
            writer
                .flush()
                .map_err(|e| format!("stdout flush error: {}", e))?;
        }
    }
    Ok(())
}

fn cmd_serve(args: &[String]) -> Result<(), String> {
    let root = extract_root_dir(args)?;
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 4747;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" | "-C" => i += 1,
            "--host" => {
                i += 1;
                host = args
                    .get(i)
                    .ok_or_else(|| "--host requires an address".to_string())?
                    .clone();
            }
            "--port" | "-p" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--port requires a port number".to_string())?;
                port = raw
                    .parse::<u16>()
                    .map_err(|_| format!("invalid port '{}'", raw))?;
            }
            other => return Err(format!("unknown option '{}' for `serve`", other)),
        }
        i += 1;
    }

    let addr = format!("{}:{}", host, port);
    let listener = TcpListener::bind(&addr)
        .map_err(|e| format!("failed binding HTTP server on {}: {}", addr, e))?;
    let local_addr = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or(addr);
    println!("AgentVault Dashboard listening on http://{}", local_addr);

    for stream in listener.incoming().flatten() {
        let _ = handle_http_client(stream, &root);
    }
    Ok(())
}

fn handle_http_client(mut stream: TcpStream, root: &Path) -> Result<(), String> {
    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|e| format!("stream clone failed: {}", e))?,
    );
    let mut request_line = String::new();
    if reader
        .read_line(&mut request_line)
        .map_err(|e| e.to_string())?
        == 0
    {
        return Ok(());
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let full_path = parts[1];

    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).map_err(|e| e.to_string())?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let mut body_bytes = vec![0u8; content_len];
    if content_len > 0 {
        reader
            .read_exact(&mut body_bytes)
            .map_err(|e| e.to_string())?;
    }
    let body_str = String::from_utf8_lossy(&body_bytes);

    let (route, query_str) = match full_path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (full_path, ""),
    };

    match (method, route) {
        ("GET", "/") | ("GET", "/index.html") => {
            write_http_response(&mut stream, 200, "text/html; charset=utf-8", DASHBOARD_HTML)
        }
        ("GET", "/api/vault") => {
            let vault = load_or_create_vault(root)?;
            write_http_response(
                &mut stream,
                200,
                "application/json",
                &vault.to_json_compact(),
            )
        }
        ("GET", "/api/status") => {
            let vault = load_or_create_vault(root)?;
            write_http_response(
                &mut stream,
                200,
                "application/json",
                &vault.stats().to_json().to_string_compact(),
            )
        }
        ("GET", "/api/recall") => {
            let vault = load_or_create_vault(root)?;
            let params = parse_query_params(query_str);
            let q = params.get("q").cloned().unwrap_or_default();
            let budget = params
                .get("budget")
                .and_then(|b| b.parse::<usize>().ok())
                .unwrap_or(DEFAULT_BUDGET_TOKENS);
            let res = recall(
                &vault,
                &RecallQuery {
                    query: q,
                    budget_tokens: budget,
                    ..RecallQuery::default()
                },
            );
            write_http_response(
                &mut stream,
                200,
                "application/json",
                &res.to_json().to_string_compact(),
            )
        }
        ("POST", "/api/remember") => {
            let json = JsonValue::parse(&body_str).map_err(|e| e.to_string())?;
            let mut vault = load_or_create_vault(root)?;
            let kind = MemoryKind::from_str(json.get_str("kind").unwrap_or("decision"))?;
            let outcome = vault.remember(
                RememberInput {
                    kind,
                    title: json.get_str("title").unwrap_or("").to_string(),
                    body: json.get_str("body").unwrap_or("").to_string(),
                    rationale: json.get_str("rationale").map(str::to_string),
                    author_agent: json
                        .get_str("author_agent")
                        .unwrap_or("dashboard")
                        .to_string(),
                    tags: json.get_string_vec("tags"),
                    files: json.get_string_vec("files"),
                    pinned: json.get_bool("pinned"),
                    status: None,
                },
                &now_iso8601(),
            )?;
            save_vault_atomic(root, &vault)?;
            let out = JsonValue::object()
                .with("created", JsonValue::Bool(outcome.created))
                .with("entry", outcome.entry.to_json());
            write_http_response(&mut stream, 200, "application/json", &out.to_string_compact())
        }
        ("POST", "/api/handoff") => {
            let json = JsonValue::parse(&body_str).map_err(|e| e.to_string())?;
            let mut vault = load_or_create_vault(root)?;
            let outcome = vault.handoff(
                HandoffInput {
                    author_agent: json
                        .get_str("author_agent")
                        .unwrap_or("dashboard")
                        .to_string(),
                    target_agent: json.get_str("target_agent").map(str::to_string),
                    summary: json.get_str("summary").unwrap_or("").to_string(),
                    title: json.get_str("title").map(str::to_string),
                    touched_files: json.get_string_vec("touched_files"),
                    blockers: json.get_string_vec("blockers"),
                    next_actions: json.get_string_vec("next_actions"),
                    tags: json.get_string_vec("tags"),
                },
                &now_iso8601(),
            )?;
            save_vault_atomic(root, &vault)?;
            let targets = default_sync_targets();
            let existing = read_existing_sync_files(root, &targets);
            let compiled = compile_sync_files(&vault, &targets, &existing)?;
            let synced = write_synced_files(root, &compiled)?;
            let out = JsonValue::object()
                .with("created", JsonValue::Bool(outcome.created))
                .with("entry", outcome.entry.to_json())
                .with("synced_files", JsonValue::str_array(&synced));
            write_http_response(&mut stream, 200, "application/json", &out.to_string_compact())
        }
        ("POST", "/api/sync") => {
            let vault = load_or_create_vault(root)?;
            let targets = default_sync_targets();
            let existing = read_existing_sync_files(root, &targets);
            let compiled = compile_sync_files(&vault, &targets, &existing)?;
            let synced = write_synced_files(root, &compiled)?;
            let out = JsonValue::object()
                .with("files", JsonValue::str_array(&synced))
                .with("vault_digest", JsonValue::String(vault.digest()));
            write_http_response(&mut stream, 200, "application/json", &out.to_string_compact())
        }
        _ => write_http_response(
            &mut stream,
            404,
            "application/json",
            "{\"error\":\"not found\"}",
        ),
    }
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
) -> Result<(), String> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let bytes = body.as_bytes();
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        status,
        reason,
        content_type,
        bytes.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(bytes))
        .map_err(|e| e.to_string())
}

fn parse_query_params(q: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
