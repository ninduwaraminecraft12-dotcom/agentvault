//! Pure-Rust JSON-RPC 2.0 Model Context Protocol (MCP) Server Engine for AgentVault.
//! Exposes: `vault_remember`, `vault_recall`, `vault_handoff`, `vault_sync`, `vault_status`.

use std::collections::BTreeMap;
use std::str::FromStr;

use crate::bm25::{recall, RecallQuery, DEFAULT_BUDGET_TOKENS};
use crate::json::JsonValue;
use crate::model::{HandoffInput, MemoryKind, RememberInput, Vault};
use crate::sync::{compile_sync_files, default_sync_targets};

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const SERVER_NAME: &str = "agentvault";
pub const SERVER_VERSION: &str = "0.1.0";

#[derive(Debug, Clone)]
pub struct McpDispatchOutput {
    /// JSON-RPC 2.0 response string (`None` for JSON-RPC notifications that carry no `id`).
    pub response_json: Option<String>,
    /// True if `vault` was modified and should be persisted to `.agentvault/vault.json`.
    pub vault_mutated: bool,
    /// Map of relative filenames (`AGENTS.md`, `CLAUDE.md`, `.cursorrules`, `HANDOFF.md`) to write.
    pub synced_files: BTreeMap<String, String>,
}

pub fn handle_jsonrpc(
    vault: &mut Vault,
    raw_request: &str,
    now_iso: &str,
    existing_sync_files: &BTreeMap<String, String>,
) -> McpDispatchOutput {
    let parsed = match JsonValue::parse(raw_request) {
        Ok(v) => v,
        Err(e) => {
            let err_resp = jsonrpc_error(JsonValue::Null, -32700, &format!("Parse error: {}", e));
            return McpDispatchOutput {
                response_json: Some(err_resp.to_string_compact()),
                vault_mutated: false,
                synced_files: BTreeMap::new(),
            };
        }
    };

    let id = parsed.get("id").cloned();
    let is_notification = id.is_none();

    let method = match parsed.get_str("method") {
        Some(m) => m,
        None => {
            if is_notification {
                return McpDispatchOutput {
                    response_json: None,
                    vault_mutated: false,
                    synced_files: BTreeMap::new(),
                };
            }
            let err_resp = jsonrpc_error(
                id.unwrap_or(JsonValue::Null),
                -32600,
                "Invalid Request: missing 'method'",
            );
            return McpDispatchOutput {
                response_json: Some(err_resp.to_string_compact()),
                vault_mutated: false,
                synced_files: BTreeMap::new(),
            };
        }
    };

    let params = parsed.get("params").cloned().unwrap_or_else(JsonValue::object);

    match method {
        "notifications/initialized" | "notifications/cancelled" => McpDispatchOutput {
            response_json: None,
            vault_mutated: false,
            synced_files: BTreeMap::new(),
        },
        "initialize" => {
            let client_version = params
                .get_str("protocolVersion")
                .unwrap_or(MCP_PROTOCOL_VERSION);
            let negotiated = match client_version {
                "2024-11-05" | "2025-03-26" | "2025-06-18" => client_version,
                _ => MCP_PROTOCOL_VERSION,
            };

            let mut tools_cap = JsonValue::object();
            tools_cap.set("listChanged", JsonValue::Bool(false));
            let mut capabilities = JsonValue::object();
            capabilities.set("tools", tools_cap);

            let mut server_info = JsonValue::object();
            server_info.set("name", JsonValue::String(SERVER_NAME.to_string()));
            server_info.set("version", JsonValue::String(SERVER_VERSION.to_string()));

            let mut result = JsonValue::object();
            result.set(
                "protocolVersion",
                JsonValue::String(negotiated.to_string()),
            );
            result.set("capabilities", capabilities);
            result.set("serverInfo", server_info);
            result.set(
                "instructions",
                JsonValue::String(
                    "AgentVault shared memory & cross-agent handoff hub. Call vault_recall at session start, vault_remember to record decisions/pitfalls/rules/tasks, vault_handoff before switching agents, and vault_sync to export AGENTS.md / CLAUDE.md / .cursorrules / HANDOFF.md."
                        .to_string(),
                ),
            );

            McpDispatchOutput {
                response_json: id.map(|req_id| jsonrpc_ok(req_id, result).to_string_compact()),
                vault_mutated: false,
                synced_files: BTreeMap::new(),
            }
        }
        "ping" => McpDispatchOutput {
            response_json: id
                .map(|req_id| jsonrpc_ok(req_id, JsonValue::object()).to_string_compact()),
            vault_mutated: false,
            synced_files: BTreeMap::new(),
        },
        "tools/list" => {
            let mut result = JsonValue::object();
            result.set("tools", JsonValue::Array(build_tool_definitions()));
            McpDispatchOutput {
                response_json: id.map(|req_id| jsonrpc_ok(req_id, result).to_string_compact()),
                vault_mutated: false,
                synced_files: BTreeMap::new(),
            }
        }
        "tools/call" => {
            let req_id = match id {
                Some(v) => v,
                None => {
                    return McpDispatchOutput {
                        response_json: None,
                        vault_mutated: false,
                        synced_files: BTreeMap::new(),
                    };
                }
            };
            let tool_name = match params.get_str("name") {
                Some(n) => n,
                None => {
                    let resp = jsonrpc_error(req_id, -32602, "tools/call missing 'name'");
                    return McpDispatchOutput {
                        response_json: Some(resp.to_string_compact()),
                        vault_mutated: false,
                        synced_files: BTreeMap::new(),
                    };
                }
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(JsonValue::object);
            dispatch_tool_call(vault, req_id, tool_name, &args, now_iso, existing_sync_files)
        }
        _ => {
            if is_notification {
                McpDispatchOutput {
                    response_json: None,
                    vault_mutated: false,
                    synced_files: BTreeMap::new(),
                }
            } else {
                let err_resp = jsonrpc_error(
                    id.unwrap_or(JsonValue::Null),
                    -32601,
                    &format!("Method not found: {}", method),
                );
                McpDispatchOutput {
                    response_json: Some(err_resp.to_string_compact()),
                    vault_mutated: false,
                    synced_files: BTreeMap::new(),
                }
            }
        }
    }
}

fn dispatch_tool_call(
    vault: &mut Vault,
    req_id: JsonValue,
    tool_name: &str,
    args: &JsonValue,
    now_iso: &str,
    existing_sync_files: &BTreeMap<String, String>,
) -> McpDispatchOutput {
    match tool_name {
        "vault_remember" => {
            let kind_str = args.get_str("kind").unwrap_or("decision");
            let kind = match MemoryKind::from_str(kind_str) {
                Ok(k) => k,
                Err(e) => return tool_error_output(req_id, &e),
            };
            let title = args.get_str("title").unwrap_or("").to_string();
            let body = args.get_str("body").unwrap_or("").to_string();
            let rationale = args.get_str("rationale").map(str::to_string);
            let author_agent = args
                .get_str("author_agent")
                .unwrap_or("mcp-agent")
                .to_string();
            let tags = args.get_string_vec("tags");
            let files = args.get_string_vec("files");
            let pinned = args.get_bool("pinned");
            let auto_sync = args.get_bool("auto_sync").unwrap_or(false);

            match vault.remember(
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
                now_iso,
            ) {
                Ok(outcome) => {
                    let synced_files = if auto_sync {
                        compile_sync_files(vault, &default_sync_targets(), existing_sync_files)
                            .unwrap_or_default()
                    } else {
                        BTreeMap::new()
                    };
                    let verb = if outcome.created {
                        "Recorded"
                    } else {
                        "Updated existing"
                    };
                    let text = format!(
                        "{} {} `{}` (sha256 `{}`): {}",
                        verb,
                        outcome.entry.kind,
                        outcome.entry.id,
                        &outcome.entry.sha256[..12],
                        outcome.entry.title
                    );
                    let mut structured = JsonValue::object();
                    structured.set("created", JsonValue::Bool(outcome.created));
                    structured.set("entry", outcome.entry.to_json());
                    structured.set("synced", JsonValue::Bool(!synced_files.is_empty()));
                    tool_ok_output(req_id, &text, structured, true, synced_files)
                }
                Err(e) => tool_error_output(req_id, &e),
            }
        }
        "vault_recall" => {
            let query = args.get_str("query").unwrap_or("").to_string();
            let budget_tokens = args
                .get_usize("budget_tokens")
                .unwrap_or(DEFAULT_BUDGET_TOKENS);
            let mut kinds = Vec::new();
            for ks in args.get_string_vec("kinds") {
                match MemoryKind::from_str(&ks) {
                    Ok(k) => kinds.push(k),
                    Err(e) => return tool_error_output(req_id, &e),
                }
            }
            let files = args.get_string_vec("files");
            let agent = args.get_str("agent").map(str::to_string);
            let include_completed = args.get_bool("include_completed").unwrap_or(false);

            let res = recall(
                vault,
                &RecallQuery {
                    query,
                    budget_tokens,
                    kinds,
                    files,
                    agent,
                    include_completed,
                },
            );
            let text = if res.hits.is_empty() {
                format!(
                    "No matching memories found in `{}` (budget: {} tokens).",
                    vault.project_name, res.budget_tokens
                )
            } else {
                format!(
                    "{}\n_Token budget: {}/{} tokens ({} hits, {} omitted)_",
                    res.rendered_context.trim_end(),
                    res.used_tokens,
                    res.budget_tokens,
                    res.hits.len(),
                    res.omitted_due_to_budget
                )
            };
            tool_ok_output(req_id, &text, res.to_json(), false, BTreeMap::new())
        }
        "vault_handoff" => {
            let author_agent = args
                .get_str("author_agent")
                .unwrap_or("mcp-agent")
                .to_string();
            let target_agent = args.get_str("target_agent").map(str::to_string);
            let summary = args.get_str("summary").unwrap_or("").to_string();
            let title = args.get_str("title").map(str::to_string);
            let touched_files = args.get_string_vec("touched_files");
            let blockers = args.get_string_vec("blockers");
            let next_actions = args.get_string_vec("next_actions");
            let tags = args.get_string_vec("tags");
            let auto_sync = args.get_bool("auto_sync").unwrap_or(true);

            match vault.handoff(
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
                now_iso,
            ) {
                Ok(outcome) => {
                    let synced_files = if auto_sync {
                        compile_sync_files(vault, &default_sync_targets(), existing_sync_files)
                            .unwrap_or_default()
                    } else {
                        BTreeMap::new()
                    };
                    let synced_names: Vec<String> = synced_files.keys().cloned().collect();
                    let text = format!(
                        "Recorded handoff `{}` by `{}`.{}\nSummary: {}",
                        outcome.entry.id,
                        outcome.entry.author_agent,
                        if synced_names.is_empty() {
                            String::new()
                        } else {
                            format!(" Synced: {}.", synced_names.join(", "))
                        },
                        outcome.entry.body
                    );
                    let mut structured = JsonValue::object();
                    structured.set("created", JsonValue::Bool(outcome.created));
                    structured.set("entry", outcome.entry.to_json());
                    structured.set("synced_files", JsonValue::str_array(&synced_names));
                    tool_ok_output(req_id, &text, structured, true, synced_files)
                }
                Err(e) => tool_error_output(req_id, &e),
            }
        }
        "vault_sync" => {
            let targets = args.get_string_vec("targets");
            match compile_sync_files(vault, &targets, existing_sync_files) {
                Ok(synced_files) => {
                    let names: Vec<String> = synced_files.keys().cloned().collect();
                    let text = format!(
                        "Compiled {} cross-agent instruction files from `{}`: {}",
                        names.len(),
                        vault.project_name,
                        names.join(", ")
                    );
                    let mut structured = JsonValue::object();
                    structured.set("files", JsonValue::str_array(&names));
                    structured.set("vault_digest", JsonValue::String(vault.digest()));
                    tool_ok_output(req_id, &text, structured, false, synced_files)
                }
                Err(e) => tool_error_output(req_id, &e),
            }
        }
        "vault_status" => {
            let stats = vault.stats();
            let handoff_line = match &stats.latest_handoff {
                Some(h) => format!(
                    "Latest handoff `{}` by `{}`: {}",
                    h.id, h.author_agent, h.body
                ),
                None => "No session handoff recorded yet.".to_string(),
            };
            let text = format!(
                "AgentVault `{}` — {} active entries ({} total, ~{} tokens) | Digest `{}`\n{}",
                stats.project_name,
                stats.active_entries,
                stats.total_entries,
                stats.total_active_tokens,
                &stats.vault_digest[..12],
                handoff_line
            );
            tool_ok_output(req_id, &text, stats.to_json(), false, BTreeMap::new())
        }
        other => tool_error_output(req_id, &format!("Unknown AgentVault MCP tool '{}'", other)),
    }
}

fn tool_ok_output(
    req_id: JsonValue,
    text: &str,
    structured: JsonValue,
    vault_mutated: bool,
    synced_files: BTreeMap<String, String>,
) -> McpDispatchOutput {
    let mut text_block = JsonValue::object();
    text_block.set("type", JsonValue::String("text".to_string()));
    text_block.set("text", JsonValue::String(text.to_string()));

    let mut result = JsonValue::object();
    result.set("content", JsonValue::Array(vec![text_block]));
    result.set("structuredContent", structured);
    result.set("isError", JsonValue::Bool(false));

    let resp = jsonrpc_ok(req_id, result);
    McpDispatchOutput {
        response_json: Some(resp.to_string_compact()),
        vault_mutated,
        synced_files,
    }
}

fn tool_error_output(req_id: JsonValue, message: &str) -> McpDispatchOutput {
    let mut text_block = JsonValue::object();
    text_block.set("type", JsonValue::String("text".to_string()));
    text_block.set("text", JsonValue::String(format!("Error: {}", message)));

    let mut result = JsonValue::object();
    result.set("content", JsonValue::Array(vec![text_block]));
    result.set("isError", JsonValue::Bool(true));

    let resp = jsonrpc_ok(req_id, result);
    McpDispatchOutput {
        response_json: Some(resp.to_string_compact()),
        vault_mutated: false,
        synced_files: BTreeMap::new(),
    }
}

fn jsonrpc_ok(id: JsonValue, result: JsonValue) -> JsonValue {
    let mut obj = JsonValue::object();
    obj.set("jsonrpc", JsonValue::String("2.0".to_string()));
    obj.set("id", id);
    obj.set("result", result);
    obj
}

fn jsonrpc_error(id: JsonValue, code: i64, message: &str) -> JsonValue {
    let mut err = JsonValue::object();
    err.set("code", JsonValue::Number(code as f64));
    err.set("message", JsonValue::String(message.to_string()));

    let mut obj = JsonValue::object();
    obj.set("jsonrpc", JsonValue::String("2.0".to_string()));
    obj.set("id", id);
    obj.set("error", err);
    obj
}

fn prop_string(desc: &str) -> JsonValue {
    JsonValue::object()
        .with("type", JsonValue::String("string".to_string()))
        .with("description", JsonValue::String(desc.to_string()))
}

fn prop_string_array(desc: &str) -> JsonValue {
    JsonValue::object()
        .with("type", JsonValue::String("array".to_string()))
        .with(
            "items",
            JsonValue::object().with("type", JsonValue::String("string".to_string())),
        )
        .with("description", JsonValue::String(desc.to_string()))
}

fn prop_bool(desc: &str) -> JsonValue {
    JsonValue::object()
        .with("type", JsonValue::String("boolean".to_string()))
        .with("description", JsonValue::String(desc.to_string()))
}

fn prop_int(desc: &str) -> JsonValue {
    JsonValue::object()
        .with("type", JsonValue::String("integer".to_string()))
        .with("description", JsonValue::String(desc.to_string()))
}

fn build_tool_definitions() -> Vec<JsonValue> {
    let remember_schema = JsonValue::object()
        .with("type", JsonValue::String("object".to_string()))
        .with(
            "properties",
            JsonValue::object()
                .with(
                    "kind",
                    JsonValue::object()
                        .with("type", JsonValue::String("string".to_string()))
                        .with(
                            "enum",
                            JsonValue::str_array(&[
                                "decision".to_string(),
                                "pitfall".to_string(),
                                "rule".to_string(),
                                "task".to_string(),
                            ]),
                        )
                        .with(
                            "description",
                            JsonValue::String(
                                "Memory category: decision, pitfall, rule, or task".to_string(),
                            ),
                        ),
                )
                .with("title", prop_string("Short summary headline"))
                .with("body", prop_string("Detailed explanation or instruction"))
                .with(
                    "rationale",
                    prop_string("Architectural reasoning or pitfall root cause"),
                )
                .with(
                    "author_agent",
                    prop_string("Agent identifier (e.g. claude-code, antigravity, cursor, codex)"),
                )
                .with("tags", prop_string_array("Search tags"))
                .with("files", prop_string_array("Associated relative file paths"))
                .with("pinned", prop_bool("Pin memory for elevated recall priority"))
                .with(
                    "auto_sync",
                    prop_bool("Automatically regenerate AGENTS.md, CLAUDE.md, .cursorrules, HANDOFF.md"),
                ),
        )
        .with(
            "required",
            JsonValue::str_array(&["kind".to_string(), "title".to_string(), "body".to_string()]),
        );

    let recall_schema = JsonValue::object()
        .with("type", JsonValue::String("object".to_string()))
        .with(
            "properties",
            JsonValue::object()
                .with(
                    "query",
                    prop_string("Keywords, identifiers, error text, or file paths (empty for startup briefing)"),
                )
                .with(
                    "budget_tokens",
                    prop_int("Strict maximum token budget for returned context (default 1200)"),
                )
                .with("kinds", prop_string_array("Optional filter by memory kinds"))
                .with("files", prop_string_array("Active editor/context file paths for boosting"))
                .with("agent", prop_string("Requesting agent identifier"))
                .with("include_completed", prop_bool("Include completed/superseded items")),
        );

    let handoff_schema = JsonValue::object()
        .with("type", JsonValue::String("object".to_string()))
        .with(
            "properties",
            JsonValue::object()
                .with(
                    "author_agent",
                    prop_string("Agent authoring this checkpoint (e.g. claude-code, antigravity, cursor)"),
                )
                .with(
                    "target_agent",
                    prop_string("Optional incoming agent (e.g. antigravity, claude-code)"),
                )
                .with("summary", prop_string("Concise summary of accomplished work and current state"))
                .with("touched_files", prop_string_array("Relative paths modified or inspected"))
                .with("blockers", prop_string_array("Unresolved blockers or environment traps"))
                .with("next_actions", prop_string_array("Concrete next steps for the incoming agent"))
                .with("tags", prop_string_array("Optional tags"))
                .with(
                    "auto_sync",
                    prop_bool("Regenerate AGENTS.md, CLAUDE.md, .cursorrules, HANDOFF.md (default true)"),
                ),
        )
        .with(
            "required",
            JsonValue::str_array(&["author_agent".to_string(), "summary".to_string()]),
        );

    let sync_schema = JsonValue::object()
        .with("type", JsonValue::String("object".to_string()))
        .with(
            "properties",
            JsonValue::object().with(
                "targets",
                prop_string_array(
                    "Instruction files to compile (default: AGENTS.md, CLAUDE.md, .cursorrules, HANDOFF.md)",
                ),
            ),
        );

    let status_schema = JsonValue::object()
        .with("type", JsonValue::String("object".to_string()))
        .with("properties", JsonValue::object());

    vec![
        JsonValue::object()
            .with("name", JsonValue::String("vault_remember".to_string()))
            .with(
                "description",
                JsonValue::String(
                    "Record a content-addressed architectural decision, pitfall warning, coding rule, or task in AgentVault."
                        .to_string(),
                ),
            )
            .with("inputSchema", remember_schema),
        JsonValue::object()
            .with("name", JsonValue::String("vault_recall".to_string()))
            .with(
                "description",
                JsonValue::String(
                    "Search shared project memory using BM25 + tag + file-path scoring within a strict token budget."
                        .to_string(),
                ),
            )
            .with("inputSchema", recall_schema),
        JsonValue::object()
            .with("name", JsonValue::String("vault_handoff".to_string()))
            .with(
                "description",
                JsonValue::String(
                    "Record a structured session handoff checkpoint so the next coding agent seamlessly resumes work."
                        .to_string(),
                ),
            )
            .with("inputSchema", handoff_schema),
        JsonValue::object()
            .with("name", JsonValue::String("vault_sync".to_string()))
            .with(
                "description",
                JsonValue::String(
                    "Compile active rules, pitfalls, decisions, and latest handoff into AGENTS.md, CLAUDE.md, .cursorrules, and HANDOFF.md."
                        .to_string(),
                ),
            )
            .with("inputSchema", sync_schema),
        JsonValue::object()
            .with("name", JsonValue::String("vault_status".to_string()))
            .with(
                "description",
                JsonValue::String(
                    "Inspect AgentVault counts by memory kind and agent, active blockers, token footprint, and latest handoff."
                        .to_string(),
                ),
            )
            .with("inputSchema", status_schema),
    ]
}
