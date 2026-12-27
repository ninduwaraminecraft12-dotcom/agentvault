//! Core data model for AgentVault: content-addressed memories, handoff checkpoints, and Vault store.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use crate::bm25::estimate_tokens;
use crate::json::JsonValue;
use crate::sha256::sha256_hex;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemoryKind {
    Decision,
    Pitfall,
    Rule,
    Task,
    Handoff,
}

impl MemoryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Pitfall => "pitfall",
            Self::Rule => "rule",
            Self::Task => "task",
            Self::Handoff => "handoff",
        }
    }

    pub fn id_prefix(self) -> &'static str {
        match self {
            Self::Decision => "dec",
            Self::Pitfall => "pit",
            Self::Rule => "rul",
            Self::Task => "tsk",
            Self::Handoff => "hnd",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Decision => "DECISION",
            Self::Pitfall => "PITFALL",
            Self::Rule => "RULE",
            Self::Task => "TASK",
            Self::Handoff => "HANDOFF",
        }
    }

    pub fn all() -> [Self; 5] {
        [
            Self::Rule,
            Self::Pitfall,
            Self::Decision,
            Self::Task,
            Self::Handoff,
        ]
    }
}

impl fmt::Display for MemoryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MemoryKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "decision" | "adr" | "dec" => Ok(Self::Decision),
            "pitfall" | "trap" | "warning" | "deadend" | "dead-end" | "pit" => Ok(Self::Pitfall),
            "rule" | "invariant" | "constraint" | "rul" => Ok(Self::Rule),
            "task" | "todo" | "work" | "tsk" => Ok(Self::Task),
            "handoff" | "checkpoint" | "session" | "hnd" => Ok(Self::Handoff),
            other => Err(format!(
                "unknown memory kind '{}': expected decision, pitfall, rule, task, or handoff",
                other
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntryStatus {
    Active,
    Completed,
    Superseded,
}

impl EntryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Superseded => "superseded",
        }
    }
}

impl fmt::Display for EntryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EntryStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "active" | "open" => Ok(Self::Active),
            "completed" | "done" | "resolved" => Ok(Self::Completed),
            "superseded" | "archived" | "obsolete" => Ok(Self::Superseded),
            other => Err(format!(
                "unknown status '{}': expected active, completed, or superseded",
                other
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub id: String,
    pub sha256: String,
    pub kind: MemoryKind,
    pub title: String,
    pub body: String,
    pub rationale: Option<String>,
    pub author_agent: String,
    pub target_agent: Option<String>,
    pub tags: Vec<String>,
    pub files: Vec<String>,
    pub blockers: Vec<String>,
    pub next_actions: Vec<String>,
    pub status: EntryStatus,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub estimated_tokens: usize,
}

impl MemoryEntry {
    pub fn format_compact_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "- **[{} `{}`]** {} _(by `{}`",
            self.kind.label(),
            self.id,
            self.title,
            self.author_agent
        ));
        if let Some(target) = &self.target_agent {
            out.push_str(&format!(" -> `{}`", target));
        }
        out.push_str(")_\n");
        if !self.body.is_empty() && self.body != self.title {
            out.push_str(&format!("  {}\n", self.body.replace('\n', "\n  ")));
        }
        if let Some(rationale) = &self.rationale {
            if !rationale.is_empty() {
                out.push_str(&format!("  - Rationale: {}\n", rationale));
            }
        }
        if !self.files.is_empty() {
            out.push_str(&format!("  - Files: `{}`\n", self.files.join("`, `")));
        }
        if !self.blockers.is_empty() {
            out.push_str(&format!("  - Blockers: {}\n", self.blockers.join("; ")));
        }
        if !self.next_actions.is_empty() {
            out.push_str(&format!(
                "  - Next Actions: {}\n",
                self.next_actions.join("; ")
            ));
        }
        if !self.tags.is_empty() {
            out.push_str(&format!("  - Tags: #{}\n", self.tags.join(" #")));
        }
        out
    }

    pub fn recompute_tokens(&mut self) {
        let rendered = self.format_compact_markdown();
        self.estimated_tokens = estimate_tokens(&rendered).max(8);
    }

    pub fn to_json(&self) -> JsonValue {
        let mut obj = JsonValue::object();
        obj.set("id", JsonValue::String(self.id.clone()));
        obj.set("sha256", JsonValue::String(self.sha256.clone()));
        obj.set("kind", JsonValue::String(self.kind.as_str().to_string()));
        obj.set("title", JsonValue::String(self.title.clone()));
        obj.set("body", JsonValue::String(self.body.clone()));
        obj.set(
            "rationale",
            match &self.rationale {
                Some(r) => JsonValue::String(r.clone()),
                None => JsonValue::Null,
            },
        );
        obj.set("author_agent", JsonValue::String(self.author_agent.clone()));
        obj.set(
            "target_agent",
            match &self.target_agent {
                Some(t) => JsonValue::String(t.clone()),
                None => JsonValue::Null,
            },
        );
        obj.set("tags", JsonValue::str_array(&self.tags));
        obj.set("files", JsonValue::str_array(&self.files));
        obj.set("blockers", JsonValue::str_array(&self.blockers));
        obj.set("next_actions", JsonValue::str_array(&self.next_actions));
        obj.set("status", JsonValue::String(self.status.as_str().to_string()));
        obj.set("pinned", JsonValue::Bool(self.pinned));
        obj.set("created_at", JsonValue::String(self.created_at.clone()));
        obj.set("updated_at", JsonValue::String(self.updated_at.clone()));
        obj.set(
            "estimated_tokens",
            JsonValue::Number(self.estimated_tokens as f64),
        );
        obj
    }

    pub fn from_json(val: &JsonValue) -> Result<Self, String> {
        let kind_str = val
            .get_str("kind")
            .ok_or_else(|| "entry missing 'kind'".to_string())?;
        let kind = MemoryKind::from_str(kind_str)?;
        let title = val
            .get_str("title")
            .ok_or_else(|| "entry missing 'title'".to_string())?
            .to_string();
        let body = val.get_str("body").unwrap_or("").to_string();
        let rationale = val
            .get_str("rationale")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let author_agent = normalize_agent_name(val.get_str("author_agent").unwrap_or("unknown"));
        let target_agent = val
            .get_str("target_agent")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_agent_name);
        let tags = normalize_tags(&val.get_string_vec("tags"));
        let files = normalize_files(&val.get_string_vec("files"));
        let blockers = normalize_list(&val.get_string_vec("blockers"));
        let next_actions = normalize_list(&val.get_string_vec("next_actions"));
        let status = val
            .get_str("status")
            .map(EntryStatus::from_str)
            .transpose()?
            .unwrap_or(EntryStatus::Active);
        let pinned = val.get_bool("pinned").unwrap_or(kind == MemoryKind::Rule);
        let created_at = val
            .get_str("created_at")
            .unwrap_or("1970-01-01T00:00:00Z")
            .to_string();
        let updated_at = val
            .get_str("updated_at")
            .unwrap_or(&created_at)
            .to_string();

        let computed_sha = compute_entry_sha256(
            kind,
            &title,
            &body,
            rationale.as_deref(),
            &tags,
            &files,
            &blockers,
            &next_actions,
        );
        let sha256 = val
            .get_str("sha256")
            .filter(|s| s.len() == 64)
            .map(str::to_string)
            .unwrap_or(computed_sha);
        let id = val
            .get_str("id")
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}-{}", kind.id_prefix(), &sha256[..12]));

        let mut entry = Self {
            id,
            sha256,
            kind,
            title,
            body,
            rationale,
            author_agent,
            target_agent,
            tags,
            files,
            blockers,
            next_actions,
            status,
            pinned,
            created_at,
            updated_at,
            estimated_tokens: 0,
        };
        if let Some(toks) = val.get_usize("estimated_tokens") {
            if toks > 0 {
                entry.estimated_tokens = toks;
            } else {
                entry.recompute_tokens();
            }
        } else {
            entry.recompute_tokens();
        }
        Ok(entry)
    }
}

#[derive(Debug, Clone)]
pub struct RememberInput {
    pub kind: MemoryKind,
    pub title: String,
    pub body: String,
    pub rationale: Option<String>,
    pub author_agent: String,
    pub tags: Vec<String>,
    pub files: Vec<String>,
    pub pinned: Option<bool>,
    pub status: Option<EntryStatus>,
}

#[derive(Debug, Clone)]
pub struct HandoffInput {
    pub author_agent: String,
    pub target_agent: Option<String>,
    pub summary: String,
    pub title: Option<String>,
    pub touched_files: Vec<String>,
    pub blockers: Vec<String>,
    pub next_actions: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RememberOutcome {
    pub entry: MemoryEntry,
    pub created: bool,
}

#[derive(Debug, Clone)]
pub struct VaultStats {
    pub project_name: String,
    pub total_entries: usize,
    pub active_entries: usize,
    pub completed_entries: usize,
    pub superseded_entries: usize,
    pub counts_by_kind: BTreeMap<String, usize>,
    pub counts_by_agent: BTreeMap<String, usize>,
    pub total_active_tokens: usize,
    pub active_blockers: Vec<String>,
    pub latest_handoff: Option<MemoryEntry>,
    pub vault_digest: String,
}

impl VaultStats {
    pub fn to_json(&self) -> JsonValue {
        let mut kind_obj = JsonValue::object();
        for (k, v) in &self.counts_by_kind {
            kind_obj.set(k.clone(), JsonValue::Number(*v as f64));
        }
        let mut agent_obj = JsonValue::object();
        for (k, v) in &self.counts_by_agent {
            agent_obj.set(k.clone(), JsonValue::Number(*v as f64));
        }
        let mut obj = JsonValue::object();
        obj.set("project_name", JsonValue::String(self.project_name.clone()));
        obj.set(
            "total_entries",
            JsonValue::Number(self.total_entries as f64),
        );
        obj.set(
            "active_entries",
            JsonValue::Number(self.active_entries as f64),
        );
        obj.set(
            "completed_entries",
            JsonValue::Number(self.completed_entries as f64),
        );
        obj.set(
            "superseded_entries",
            JsonValue::Number(self.superseded_entries as f64),
        );
        obj.set("counts_by_kind", kind_obj);
        obj.set("counts_by_agent", agent_obj);
        obj.set(
            "total_active_tokens",
            JsonValue::Number(self.total_active_tokens as f64),
        );
        obj.set(
            "active_blockers",
            JsonValue::str_array(&self.active_blockers),
        );
        obj.set(
            "latest_handoff",
            match &self.latest_handoff {
                Some(h) => h.to_json(),
                None => JsonValue::Null,
            },
        );
        obj.set("vault_digest", JsonValue::String(self.vault_digest.clone()));
        obj
    }
}

#[derive(Debug, Clone)]
pub struct Vault {
    pub schema_version: u32,
    pub project_name: String,
    pub description: String,
    pub created_at: String,
    pub updated_at: String,
    pub entries: Vec<MemoryEntry>,
}

impl Vault {
    pub fn new(
        project_name: impl Into<String>,
        description: impl Into<String>,
        now_iso: &str,
    ) -> Self {
        let name = project_name.into();
        let desc = description.into();
        Self {
            schema_version: SCHEMA_VERSION,
            project_name: if name.trim().is_empty() {
                "workspace".to_string()
            } else {
                name.trim().to_string()
            },
            description: desc.trim().to_string(),
            created_at: now_iso.to_string(),
            updated_at: now_iso.to_string(),
            entries: Vec::new(),
        }
    }

    pub fn digest(&self) -> String {
        let mut concat = String::new();
        concat.push_str(&self.project_name);
        concat.push('\n');
        for entry in &self.entries {
            concat.push_str(&entry.id);
            concat.push(':');
            concat.push_str(&entry.sha256);
            concat.push(':');
            concat.push_str(entry.status.as_str());
            concat.push('\n');
        }
        sha256_hex(concat.as_bytes())
    }

    pub fn remember(
        &mut self,
        input: RememberInput,
        now_iso: &str,
    ) -> Result<RememberOutcome, String> {
        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err("memory title cannot be empty".to_string());
        }
        let body = if input.body.trim().is_empty() {
            title.clone()
        } else {
            input.body.trim().to_string()
        };
        let rationale = input
            .rationale
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let author_agent = normalize_agent_name(&input.author_agent);
        let tags = normalize_tags(&input.tags);
        let files = normalize_files(&input.files);
        let pinned = input.pinned.unwrap_or(input.kind == MemoryKind::Rule);
        let status = input.status.unwrap_or(EntryStatus::Active);

        let sha256 = compute_entry_sha256(
            input.kind,
            &title,
            &body,
            rationale.as_deref(),
            &tags,
            &files,
            &[],
            &[],
        );

        if let Some(existing) = self.entries.iter_mut().find(|e| e.sha256 == sha256) {
            existing.updated_at = now_iso.to_string();
            existing.author_agent = author_agent;
            existing.status = status;
            if input.pinned.is_some() {
                existing.pinned = pinned;
            }
            existing.recompute_tokens();
            self.updated_at = now_iso.to_string();
            return Ok(RememberOutcome {
                entry: existing.clone(),
                created: false,
            });
        }

        let id = self.allocate_unique_id(input.kind, &sha256);
        let mut entry = MemoryEntry {
            id,
            sha256,
            kind: input.kind,
            title,
            body,
            rationale,
            author_agent,
            target_agent: None,
            tags,
            files,
            blockers: Vec::new(),
            next_actions: Vec::new(),
            status,
            pinned,
            created_at: now_iso.to_string(),
            updated_at: now_iso.to_string(),
            estimated_tokens: 0,
        };
        entry.recompute_tokens();
        self.entries.push(entry.clone());
        self.updated_at = now_iso.to_string();
        Ok(RememberOutcome {
            entry,
            created: true,
        })
    }

    pub fn handoff(
        &mut self,
        input: HandoffInput,
        now_iso: &str,
    ) -> Result<RememberOutcome, String> {
        let summary = input.summary.trim().to_string();
        if summary.is_empty() {
            return Err("handoff summary cannot be empty".to_string());
        }
        let author_agent = normalize_agent_name(&input.author_agent);
        let target_agent = input
            .target_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_agent_name);
        let title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                let headline: String = summary.lines().next().unwrap_or(&summary).chars().take(76).collect();
                if let Some(target) = &target_agent {
                    format!("Handoff ({} -> {}): {}", author_agent, target, headline)
                } else {
                    format!("Handoff ({}): {}", author_agent, headline)
                }
            });

        let files = normalize_files(&input.touched_files);
        let blockers = normalize_list(&input.blockers);
        let next_actions = normalize_list(&input.next_actions);
        let mut tags = input.tags;
        tags.push("handoff".to_string());
        tags.push(author_agent.clone());
        if let Some(t) = &target_agent {
            tags.push(t.clone());
        }
        let tags = normalize_tags(&tags);

        let sha256 = compute_entry_sha256(
            MemoryKind::Handoff,
            &title,
            &summary,
            None,
            &tags,
            &files,
            &blockers,
            &next_actions,
        );

        if let Some(existing) = self.entries.iter_mut().find(|e| e.sha256 == sha256) {
            existing.updated_at = now_iso.to_string();
            existing.target_agent = target_agent;
            existing.status = EntryStatus::Active;
            existing.recompute_tokens();
            self.updated_at = now_iso.to_string();
            return Ok(RememberOutcome {
                entry: existing.clone(),
                created: false,
            });
        }

        let id = self.allocate_unique_id(MemoryKind::Handoff, &sha256);
        let mut entry = MemoryEntry {
            id,
            sha256,
            kind: MemoryKind::Handoff,
            title,
            body: summary,
            rationale: None,
            author_agent,
            target_agent,
            tags,
            files,
            blockers,
            next_actions,
            status: EntryStatus::Active,
            pinned: false,
            created_at: now_iso.to_string(),
            updated_at: now_iso.to_string(),
            estimated_tokens: 0,
        };
        entry.recompute_tokens();
        self.entries.push(entry.clone());
        self.updated_at = now_iso.to_string();
        Ok(RememberOutcome {
            entry,
            created: true,
        })
    }

    pub fn update_status(
        &mut self,
        id: &str,
        status: EntryStatus,
        now_iso: &str,
    ) -> Result<MemoryEntry, String> {
        let trimmed = id.trim();
        let found = self
            .entries
            .iter_mut()
            .find(|e| e.id == trimmed || e.sha256.starts_with(trimmed))
            .ok_or_else(|| format!("no memory entry found matching id '{}'", trimmed))?;
        found.status = status;
        found.updated_at = now_iso.to_string();
        let out = found.clone();
        self.updated_at = now_iso.to_string();
        Ok(out)
    }

    pub fn latest_handoff(&self) -> Option<&MemoryEntry> {
        self.entries
            .iter()
            .filter(|e| e.kind == MemoryKind::Handoff && e.status == EntryStatus::Active)
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
    }

    pub fn stats(&self) -> VaultStats {
        let mut counts_by_kind = BTreeMap::new();
        for kind in MemoryKind::all() {
            counts_by_kind.insert(kind.as_str().to_string(), 0usize);
        }
        let mut counts_by_agent = BTreeMap::new();
        let mut active_entries = 0usize;
        let mut completed_entries = 0usize;
        let mut superseded_entries = 0usize;
        let mut total_active_tokens = 0usize;

        for entry in &self.entries {
            match entry.status {
                EntryStatus::Active => {
                    active_entries += 1;
                    total_active_tokens += entry.estimated_tokens;
                    *counts_by_kind
                        .entry(entry.kind.as_str().to_string())
                        .or_insert(0) += 1;
                }
                EntryStatus::Completed => completed_entries += 1,
                EntryStatus::Superseded => superseded_entries += 1,
            }
            *counts_by_agent
                .entry(entry.author_agent.clone())
                .or_insert(0) += 1;
        }

        let latest_handoff = self.latest_handoff().cloned();
        let active_blockers = latest_handoff
            .as_ref()
            .map(|h| h.blockers.clone())
            .unwrap_or_default();

        VaultStats {
            project_name: self.project_name.clone(),
            total_entries: self.entries.len(),
            active_entries,
            completed_entries,
            superseded_entries,
            counts_by_kind,
            counts_by_agent,
            total_active_tokens,
            active_blockers,
            latest_handoff,
            vault_digest: self.digest(),
        }
    }

    pub fn to_json(&self) -> JsonValue {
        let mut obj = JsonValue::object();
        obj.set(
            "schema_version",
            JsonValue::Number(self.schema_version as f64),
        );
        obj.set("project_name", JsonValue::String(self.project_name.clone()));
        obj.set("description", JsonValue::String(self.description.clone()));
        obj.set("created_at", JsonValue::String(self.created_at.clone()));
        obj.set("updated_at", JsonValue::String(self.updated_at.clone()));
        obj.set(
            "entries",
            JsonValue::Array(self.entries.iter().map(MemoryEntry::to_json).collect()),
        );
        obj
    }

    pub fn to_json_pretty(&self) -> String {
        self.to_json().to_string_pretty()
    }

    pub fn to_json_compact(&self) -> String {
        self.to_json().to_string_compact()
    }

    pub fn from_json(val: &JsonValue) -> Result<Self, String> {
        let schema_version = val.get_u64("schema_version").unwrap_or(1) as u32;
        let project_name = val
            .get_str("project_name")
            .unwrap_or("workspace")
            .to_string();
        let description = val.get_str("description").unwrap_or("").to_string();
        let created_at = val
            .get_str("created_at")
            .unwrap_or("1970-01-01T00:00:00Z")
            .to_string();
        let updated_at = val
            .get_str("updated_at")
            .unwrap_or(&created_at)
            .to_string();

        let mut entries = Vec::new();
        if let Some(arr) = val.get("entries").and_then(JsonValue::as_array) {
            for item in arr {
                entries.push(MemoryEntry::from_json(item)?);
            }
        }

        Ok(Self {
            schema_version,
            project_name,
            description,
            created_at,
            updated_at,
            entries,
        })
    }

    pub fn from_json_str(s: &str) -> Result<Self, String> {
        let val = JsonValue::parse(s).map_err(|e| e.to_string())?;
        Self::from_json(&val)
    }

    fn allocate_unique_id(&self, kind: MemoryKind, sha256: &str) -> String {
        for len in [10usize, 12, 16, 24, 32] {
            let candidate = format!("{}-{}", kind.id_prefix(), &sha256[..len]);
            if !self.entries.iter().any(|e| e.id == candidate) {
                return candidate;
            }
        }
        format!("{}-{}", kind.id_prefix(), sha256)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn compute_entry_sha256(
    kind: MemoryKind,
    title: &str,
    body: &str,
    rationale: Option<&str>,
    tags: &[String],
    files: &[String],
    blockers: &[String],
    next_actions: &[String],
) -> String {
    let mut canonical = String::new();
    canonical.push_str(kind.as_str());
    canonical.push('\0');
    canonical.push_str(title.trim());
    canonical.push('\0');
    canonical.push_str(body.trim());
    canonical.push('\0');
    canonical.push_str(rationale.unwrap_or("").trim());
    canonical.push('\0');
    canonical.push_str(&tags.join(","));
    canonical.push('\0');
    canonical.push_str(&files.join(","));
    canonical.push('\0');
    canonical.push_str(&blockers.join("\x1f"));
    canonical.push('\0');
    canonical.push_str(&next_actions.join("\x1f"));
    sha256_hex(canonical.as_bytes())
}

pub fn normalize_agent_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else if c.is_whitespace() {
                '-'
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '-' || c == '_');
    if trimmed.is_empty() {
        "agent".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for t in tags {
        for part in t.split(',') {
            let norm: String = part
                .trim()
                .trim_start_matches('#')
                .to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
                .collect();
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out.sort();
    out
}

pub fn normalize_files(files: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for f in files {
        for part in f.split(',') {
            let norm = part
                .trim()
                .replace('\\', "/")
                .trim_start_matches("./")
                .to_string();
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out.sort();
    out
}

pub fn normalize_list(items: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Converts UNIX epoch seconds to an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`)
/// using Howard Hinnant's civil-from-days algorithm (pure integer math, zero external crates).
pub fn unix_secs_to_iso8601(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, m, d, hour, minute, second
    )
}
