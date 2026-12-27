//! Universal Instruction Sync & Handoff Exporter (`AGENTS.md`, `CLAUDE.md`, `.cursorrules`, `HANDOFF.md`).

use std::collections::BTreeMap;

use crate::model::{EntryStatus, MemoryEntry, MemoryKind, Vault};

pub const MARKER_START: &str = "<!-- AGENTVAULT:START -->";
pub const MARKER_END: &str = "<!-- AGENTVAULT:END -->";

pub const TARGET_AGENTS_MD: &str = "AGENTS.md";
pub const TARGET_CLAUDE_MD: &str = "CLAUDE.md";
pub const TARGET_CURSORRULES: &str = ".cursorrules";
pub const TARGET_HANDOFF_MD: &str = "HANDOFF.md";

pub fn default_sync_targets() -> Vec<String> {
    vec![
        TARGET_AGENTS_MD.to_string(),
        TARGET_CLAUDE_MD.to_string(),
        TARGET_CURSORRULES.to_string(),
        TARGET_HANDOFF_MD.to_string(),
    ]
}

/// Compiles the requested drop-in instruction files from the Vault.
/// If `existing_files` provides prior file contents containing user notes outside
/// `<!-- AGENTVAULT:START --> ... <!-- AGENTVAULT:END -->`, user notes are preserved!
pub fn compile_sync_files(
    vault: &Vault,
    targets: &[String],
    existing_files: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let list = if targets.is_empty() {
        default_sync_targets()
    } else {
        targets.to_vec()
    };

    let mut out = BTreeMap::new();
    for target in list {
        let trimmed = target.trim();
        let generated = match trimmed {
            TARGET_AGENTS_MD => compile_agents_md(vault),
            TARGET_CLAUDE_MD => compile_claude_md(vault),
            TARGET_CURSORRULES => compile_cursorrules(vault),
            TARGET_HANDOFF_MD => compile_handoff_md(vault),
            other => {
                return Err(format!(
                    "unsupported sync target '{}': expected AGENTS.md, CLAUDE.md, .cursorrules, or HANDOFF.md",
                    other
                ));
            }
        };

        let merged = if let Some(existing) = existing_files.get(trimmed) {
            merge_fenced_content(existing, &generated, trimmed != TARGET_CURSORRULES)
        } else if trimmed == TARGET_CURSORRULES {
            generated
        } else {
            format!("{}\n{}\n{}\n", MARKER_START, generated.trim_end(), MARKER_END)
        };

        out.insert(trimmed.to_string(), merged);
    }

    Ok(out)
}

fn merge_fenced_content(existing: &str, generated: &str, use_html_fence: bool) -> String {
    if !use_html_fence {
        return generated.to_string();
    }
    if let (Some(start_idx), Some(end_idx)) =
        (existing.find(MARKER_START), existing.find(MARKER_END))
    {
        if start_idx < end_idx {
            let before = &existing[..start_idx];
            let after = &existing[end_idx + MARKER_END.len()..];
            return format!(
                "{}{}\n{}\n{}{}",
                before,
                MARKER_START,
                generated.trim_end(),
                MARKER_END,
                after
            );
        }
    }
    format!("{}\n{}\n{}\n", MARKER_START, generated.trim_end(), MARKER_END)
}

fn active_of_kind(vault: &Vault, kind: MemoryKind) -> Vec<&MemoryEntry> {
    let mut items: Vec<&MemoryEntry> = vault
        .entries
        .iter()
        .filter(|e| e.kind == kind && e.status == EntryStatus::Active)
        .collect();
    items.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

pub fn compile_agents_md(vault: &Vault) -> String {
    let rules = active_of_kind(vault, MemoryKind::Rule);
    let pitfalls = active_of_kind(vault, MemoryKind::Pitfall);
    let decisions = active_of_kind(vault, MemoryKind::Decision);
    let tasks = active_of_kind(vault, MemoryKind::Task);
    let latest_handoff = vault.latest_handoff();
    let digest = &vault.digest()[..12];

    let mut md = String::new();
    md.push_str(&format!(
        "# AGENTS.md — `{}` Shared Agent Memory\n\n",
        vault.project_name
    ));
    if !vault.description.is_empty() {
        md.push_str(&format!("> {}\n\n", vault.description));
    }
    md.push_str(&format!(
        "_Auto-synced from `.agentvault/vault.json` (digest `{}` | updated `{}`). Compatible with Antigravity (AGY), OpenAI Codex, OpenCode, Gemini CLI, and MCP hosts._\n\n",
        digest, vault.updated_at
    ));

    // Latest Handoff first so incoming agents immediately pick up where the previous agent stopped
    md.push_str("## 1. Latest Cross-Agent Handoff\n\n");
    if let Some(h) = latest_handoff {
        let route = match &h.target_agent {
            Some(target) => format!("`{}` -> `{}`", h.author_agent, target),
            None => format!("`{}` -> `any-agent`", h.author_agent),
        };
        md.push_str(&format!(
            "- **Checkpoint**: `{}` ({} at `{}`)\n",
            h.id, route, h.updated_at
        ));
        md.push_str(&format!("- **Summary**: {}\n", h.body));
        if !h.files.is_empty() {
            md.push_str(&format!(
                "- **Touched Files**: `{}`\n",
                h.files.join("`, `")
            ));
        }
        if !h.blockers.is_empty() {
            md.push_str("- **Active Blockers**:\n");
            for b in &h.blockers {
                md.push_str(&format!("  - ⚠️ {}\n", b));
            }
        }
        if !h.next_actions.is_empty() {
            md.push_str("- **Next Actions**:\n");
            for n in &h.next_actions {
                md.push_str(&format!("  - [ ] {}\n", n));
            }
        }
        md.push('\n');
    } else {
        md.push_str("_No session handoff recorded yet. Run `agentvault handoff` or call `vault_handoff` before ending your session._\n\n");
    }

    // Non-Negotiable Rules
    md.push_str("## 2. Non-Negotiable Rules & Invariants\n\n");
    if rules.is_empty() {
        md.push_str("_No active rules recorded._\n\n");
    } else {
        for r in &rules {
            md.push_str(&format!("- **[`{}`] {}**: {}\n", r.id, r.title, r.body));
            if let Some(rat) = &r.rationale {
                md.push_str(&format!("  - _Why_: {}\n", rat));
            }
            if !r.files.is_empty() {
                md.push_str(&format!("  - _Applies to_: `{}`\n", r.files.join("`, `")));
            }
        }
        md.push('\n');
    }

    // Pitfalls & Dead Ends
    md.push_str("## 3. Pitfalls & Dead Ends (DO NOT REPEAT)\n\n");
    if pitfalls.is_empty() {
        md.push_str("_No pitfalls recorded._\n\n");
    } else {
        for p in &pitfalls {
            md.push_str(&format!(
                "- 🛑 **[`{}`] {}** _(discovered by `{}`)_: {}\n",
                p.id, p.title, p.author_agent, p.body
            ));
            if let Some(rat) = &p.rationale {
                md.push_str(&format!("  - _Root cause_: {}\n", rat));
            }
            if !p.files.is_empty() {
                md.push_str(&format!("  - _Files_: `{}`\n", p.files.join("`, `")));
            }
        }
        md.push('\n');
    }

    // Architectural Decisions
    md.push_str("## 4. Architectural Decision Ledger\n\n");
    if decisions.is_empty() {
        md.push_str("_No architectural decisions recorded._\n\n");
    } else {
        for d in &decisions {
            md.push_str(&format!(
                "- **[`{}`] {}** _(by `{}`)_: {}\n",
                d.id, d.title, d.author_agent, d.body
            ));
            if let Some(rat) = &d.rationale {
                md.push_str(&format!("  - _Rationale_: {}\n", rat));
            }
            if !d.files.is_empty() {
                md.push_str(&format!("  - _Files_: `{}`\n", d.files.join("`, `")));
            }
        }
        md.push('\n');
    }

    // Active Tasks
    md.push_str("## 5. Active Tasks\n\n");
    if tasks.is_empty() {
        md.push_str("_No open tasks._\n\n");
    } else {
        for t in &tasks {
            md.push_str(&format!("- [ ] **[`{}`] {}** — {}\n", t.id, t.title, t.body));
        }
        md.push('\n');
    }

    md.push_str("## 6. Keeping Memory Updated\n\n");
    md.push_str("- Query targeted memory within a token budget: `agentvault recall \"<topic>\" --budget 800` (or MCP `vault_recall`).\n");
    md.push_str("- Record new architectural choices or traps: `agentvault remember --kind decision|pitfall|rule|task ...` (or MCP `vault_remember`).\n");
    md.push_str("- Before switching agents, checkpoint your session: `agentvault handoff --from <agent> --summary \"...\"` (or MCP `vault_handoff`).\n");
    md
}

pub fn compile_claude_md(vault: &Vault) -> String {
    let rules = active_of_kind(vault, MemoryKind::Rule);
    let pitfalls = active_of_kind(vault, MemoryKind::Pitfall);
    let decisions = active_of_kind(vault, MemoryKind::Decision);
    let tasks = active_of_kind(vault, MemoryKind::Task);
    let latest_handoff = vault.latest_handoff();

    let mut md = String::new();
    md.push_str(&format!(
        "# CLAUDE.md — `{}` Project Memory (AgentVault)\n\n",
        vault.project_name
    ));
    md.push_str("This repository uses **AgentVault** (`.agentvault/vault.json`) to share memory across Claude Code, Antigravity, Cursor, Codex, and Gemini CLI.\n\n");

    if let Some(h) = latest_handoff {
        md.push_str("## Current Session Handoff\n\n");
        md.push_str(&format!(
            "- **From**: `{}`{}\n",
            h.author_agent,
            h.target_agent
                .as_ref()
                .map(|t| format!(" -> **To**: `{}`", t))
                .unwrap_or_default()
        ));
        md.push_str(&format!("- **Summary**: {}\n", h.body));
        if !h.files.is_empty() {
            md.push_str(&format!("- **Touched**: `{}`\n", h.files.join("`, `")));
        }
        if !h.blockers.is_empty() {
            md.push_str(&format!("- **Blockers**: {}\n", h.blockers.join(" | ")));
        }
        if !h.next_actions.is_empty() {
            md.push_str("- **Immediate Next Steps**:\n");
            for step in &h.next_actions {
                md.push_str(&format!("  1. {}\n", step));
            }
        }
        md.push('\n');
    }

    md.push_str("## Critical Pitfalls — Never Repeat These\n\n");
    if pitfalls.is_empty() {
        md.push_str("- None recorded yet.\n\n");
    } else {
        for p in &pitfalls {
            md.push_str(&format!("- **{}** (`{}`): {}", p.title, p.id, p.body));
            if let Some(rat) = &p.rationale {
                md.push_str(&format!(" _(Why: {})_", rat));
            }
            md.push('\n');
        }
        md.push('\n');
    }

    md.push_str("## Mandatory Project Rules\n\n");
    if rules.is_empty() {
        md.push_str("- None recorded yet.\n\n");
    } else {
        for r in &rules {
            md.push_str(&format!("- **{}** (`{}`): {}\n", r.title, r.id, r.body));
        }
        md.push('\n');
    }

    md.push_str("## Architectural Decisions\n\n");
    if decisions.is_empty() {
        md.push_str("- None recorded yet.\n\n");
    } else {
        for d in &decisions {
            md.push_str(&format!("- **{}** (`{}`): {}", d.title, d.id, d.body));
            if let Some(rat) = &d.rationale {
                md.push_str(&format!(" — _Rationale_: {}", rat));
            }
            md.push('\n');
        }
        md.push('\n');
    }

    if !tasks.is_empty() {
        md.push_str("## Open Work Items\n\n");
        for t in &tasks {
            md.push_str(&format!("- [ ] `{}` **{}**: {}\n", t.id, t.title, t.body));
        }
        md.push('\n');
    }

    md.push_str("## AgentVault Protocol for Claude Code\n\n");
    md.push_str("- At task start, call MCP `vault_recall` (or `node bin/agentvault.mjs recall \"<query>\" --budget 1000`).\n");
    md.push_str("- Record any new dead-end immediately as a `pitfall` via `vault_remember`.\n");
    md.push_str("- Before finishing, call `vault_handoff` with `author_agent: \"claude-code\"` so the next agent inherits full context.\n");
    md
}

pub fn compile_cursorrules(vault: &Vault) -> String {
    let rules = active_of_kind(vault, MemoryKind::Rule);
    let pitfalls = active_of_kind(vault, MemoryKind::Pitfall);
    let decisions = active_of_kind(vault, MemoryKind::Decision);
    let latest_handoff = vault.latest_handoff();

    let mut out = String::new();
    out.push_str(&format!(
        "# .cursorrules — {} (Auto-generated by AgentVault)\n",
        vault.project_name
    ));
    out.push_str("# Source of truth: .agentvault/vault.json | Re-sync with `agentvault sync`\n\n");

    out.push_str("[RULES — ALWAYS ENFORCE]\n");
    if rules.is_empty() {
        out.push_str("- Follow existing repository conventions and keep .agentvault/vault.json updated.\n");
    } else {
        for (i, r) in rules.iter().enumerate() {
            out.push_str(&format!("{}. [{}] {}: {}\n", i + 1, r.id, r.title, r.body));
        }
    }
    out.push('\n');

    out.push_str("[PITFALLS — NEVER REPEAT]\n");
    if pitfalls.is_empty() {
        out.push_str("- No pitfalls recorded yet.\n");
    } else {
        for p in &pitfalls {
            out.push_str(&format!("- DO NOT: {} — {} ({})\n", p.title, p.body, p.id));
        }
    }
    out.push('\n');

    out.push_str("[ARCHITECTURAL DECISIONS]\n");
    if decisions.is_empty() {
        out.push_str("- No decisions recorded yet.\n");
    } else {
        for d in &decisions {
            out.push_str(&format!("- [{}] {}: {}\n", d.id, d.title, d.body));
        }
    }
    out.push('\n');

    if let Some(h) = latest_handoff {
        out.push_str("[LATEST SESSION HANDOFF]\n");
        out.push_str(&format!("Last Agent: {}\n", h.author_agent));
        if let Some(t) = &h.target_agent {
            out.push_str(&format!("Next Agent: {}\n", t));
        }
        out.push_str(&format!("Summary: {}\n", h.body));
        if !h.files.is_empty() {
            out.push_str(&format!("Touched Files: {}\n", h.files.join(", ")));
        }
        if !h.blockers.is_empty() {
            out.push_str(&format!("Blockers: {}\n", h.blockers.join(" | ")));
        }
        if !h.next_actions.is_empty() {
            out.push_str(&format!("Next Actions: {}\n", h.next_actions.join(" | ")));
        }
    }

    out
}

pub fn compile_handoff_md(vault: &Vault) -> String {
    let mut handoffs: Vec<&MemoryEntry> = vault
        .entries
        .iter()
        .filter(|e| e.kind == MemoryKind::Handoff)
        .collect();
    handoffs.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let tasks = active_of_kind(vault, MemoryKind::Task);
    let pitfalls = active_of_kind(vault, MemoryKind::Pitfall);

    let mut md = String::new();
    md.push_str(&format!(
        "# HANDOFF.md — `{}` Cross-Agent Session Relay\n\n",
        vault.project_name
    ));

    if let Some(latest) = handoffs.first() {
        md.push_str("## Active Relay Checkpoint\n\n");
        md.push_str("| Field | Value |\n|---|---|\n");
        md.push_str(&format!("| **Checkpoint ID** | `{}` |\n", latest.id));
        md.push_str(&format!("| **SHA-256** | `{}` |\n", &latest.sha256[..16]));
        md.push_str(&format!("| **Author Agent** | `{}` |\n", latest.author_agent));
        md.push_str(&format!(
            "| **Target Agent** | `{}` |\n",
            latest.target_agent.as_deref().unwrap_or("any")
        ));
        md.push_str(&format!("| **Timestamp** | `{}` |\n\n", latest.updated_at));

        md.push_str("### Session Summary\n\n");
        md.push_str(&format!("{}\n\n", latest.body));

        md.push_str("### Touched Files\n\n");
        if latest.files.is_empty() {
            md.push_str("_None listed._\n\n");
        } else {
            for f in &latest.files {
                md.push_str(&format!("- `{}`\n", f));
            }
            md.push('\n');
        }

        md.push_str("### Blockers & Watchouts\n\n");
        if latest.blockers.is_empty() {
            md.push_str("_No blockers reported._\n\n");
        } else {
            for b in &latest.blockers {
                md.push_str(&format!("- ⚠️ {}\n", b));
            }
            md.push('\n');
        }

        md.push_str("### Next Actions for Incoming Agent\n\n");
        if latest.next_actions.is_empty() {
            md.push_str("_No explicit next actions listed._\n\n");
        } else {
            for n in &latest.next_actions {
                md.push_str(&format!("- [ ] {}\n", n));
            }
            md.push('\n');
        }
    } else {
        md.push_str("_No session handoff checkpoints recorded yet._\n\n");
    }

    if !tasks.is_empty() {
        md.push_str("## Open Vault Tasks\n\n");
        for t in &tasks {
            md.push_str(&format!("- [ ] **[`{}`] {}** — {}\n", t.id, t.title, t.body));
        }
        md.push('\n');
    }

    if !pitfalls.is_empty() {
        md.push_str("## Active Pitfall Warnings\n\n");
        for p in &pitfalls {
            md.push_str(&format!("- 🛑 **[`{}`] {}**: {}\n", p.id, p.title, p.body));
        }
        md.push('\n');
    }

    if handoffs.len() > 1 {
        md.push_str("## Previous Handoff History\n\n");
        for prev in handoffs.iter().skip(1).take(10) {
            let target_note = prev
                .target_agent
                .as_ref()
                .map(|t| format!(" -> `{}`", t))
                .unwrap_or_default();
            md.push_str(&format!(
                "- `{}` (`{}`{}, `{}`): {}\n",
                prev.id, prev.author_agent, target_note, prev.updated_at, prev.body
            ));
        }
    }

    md
}
