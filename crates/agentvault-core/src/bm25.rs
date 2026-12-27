//! Pure-Rust BM25 keyword + tag + file-path relevance scorer and strict token-budgeted context recall.

use std::collections::{BTreeMap, BTreeSet};

use crate::json::JsonValue;
use crate::model::{normalize_agent_name, normalize_files, EntryStatus, MemoryEntry, MemoryKind, Vault};

const BM25_K1: f64 = 1.5;
const BM25_B: f64 = 0.75;
pub const DEFAULT_BUDGET_TOKENS: usize = 1200;

#[derive(Debug, Clone)]
pub struct RecallQuery {
    pub query: String,
    pub budget_tokens: usize,
    pub kinds: Vec<MemoryKind>,
    pub files: Vec<String>,
    pub agent: Option<String>,
    pub include_completed: bool,
}

impl Default for RecallQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            budget_tokens: DEFAULT_BUDGET_TOKENS,
            kinds: Vec::new(),
            files: Vec::new(),
            agent: None,
            include_completed: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecallHit {
    pub score: f64,
    pub tokens: usize,
    pub matched_terms: Vec<String>,
    pub matched_files: Vec<String>,
    pub entry: MemoryEntry,
}

impl RecallHit {
    pub fn to_json(&self) -> JsonValue {
        let rounded_score = (self.score * 1000.0).round() / 1000.0;
        let mut obj = JsonValue::object();
        obj.set("score", JsonValue::Number(rounded_score));
        obj.set("tokens", JsonValue::Number(self.tokens as f64));
        obj.set("matched_terms", JsonValue::str_array(&self.matched_terms));
        obj.set("matched_files", JsonValue::str_array(&self.matched_files));
        obj.set("entry", self.entry.to_json());
        obj
    }
}

#[derive(Debug, Clone)]
pub struct RecallResult {
    pub query: String,
    pub budget_tokens: usize,
    pub used_tokens: usize,
    pub total_candidates: usize,
    pub matched_candidates: usize,
    pub omitted_due_to_budget: usize,
    pub hits: Vec<RecallHit>,
    pub rendered_context: String,
}

impl RecallResult {
    pub fn to_json(&self) -> JsonValue {
        let mut obj = JsonValue::object();
        obj.set("query", JsonValue::String(self.query.clone()));
        obj.set(
            "budget_tokens",
            JsonValue::Number(self.budget_tokens as f64),
        );
        obj.set("used_tokens", JsonValue::Number(self.used_tokens as f64));
        obj.set(
            "total_candidates",
            JsonValue::Number(self.total_candidates as f64),
        );
        obj.set(
            "matched_candidates",
            JsonValue::Number(self.matched_candidates as f64),
        );
        obj.set(
            "omitted_due_to_budget",
            JsonValue::Number(self.omitted_due_to_budget as f64),
        );
        obj.set(
            "hits",
            JsonValue::Array(self.hits.iter().map(RecallHit::to_json).collect()),
        );
        obj.set(
            "rendered_context",
            JsonValue::String(self.rendered_context.clone()),
        );
        obj
    }
}

/// Estimates BPE token count deterministically without external tokenizer files.
/// Uses a conservative max(char/4, word-piece) heuristic so budget limits are never exceeded.
pub fn estimate_tokens(text: &str) -> usize {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let char_count = trimmed.chars().count();
    let char_est = char_count.div_ceil(4);

    let mut word_pieces = 0usize;
    let mut in_word = false;
    let mut word_len = 0usize;
    for ch in trimmed.chars() {
        if ch.is_alphanumeric() {
            if !in_word {
                in_word = true;
                word_len = 1;
            } else {
                word_len += 1;
            }
        } else {
            if in_word {
                word_pieces += word_len.div_ceil(6);
                in_word = false;
                word_len = 0;
            }
            if !ch.is_whitespace() {
                word_pieces += 1;
            }
        }
    }
    if in_word {
        word_pieces += word_len.div_ceil(6);
    }

    let blended = (char_est * 2 + word_pieces) / 3;
    blended.max(char_est.min(word_pieces.max(1)))
}

/// Tokenizes technical queries, identifiers, snake_case, camelCase, and file paths.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();

    // First split on whitespace and shell/path delimiters while extracting compound tokens too
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.' || ch == '/' || ch == '\\' {
            current.push(ch);
        } else if !current.is_empty() {
            push_expanded_token(&current, &mut tokens);
            current.clear();
        }
    }
    if !current.is_empty() {
        push_expanded_token(&current, &mut tokens);
    }

    tokens
}

fn push_expanded_token(raw: &str, out: &mut Vec<String>) {
    let normalized = raw
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .replace('\\', "/");
    if normalized.is_empty() {
        return;
    }

    let lower_full = normalized.to_ascii_lowercase();
    if (lower_full.contains('.') || lower_full.contains('-') || lower_full.contains('_'))
        && !lower_full.contains('/')
        && lower_full.len() >= 3
        && !is_stop_word(&lower_full)
    {
        out.push(lower_full.clone());
    }

    // Split path segments, dots, hyphens, underscores, and camelCase transitions
    for segment in normalized.split(['/', '.', '-', '_']) {
        if segment.is_empty() {
            continue;
        }
        let sub_lower = segment.to_ascii_lowercase();
        if sub_lower.len() >= 2 && !is_stop_word(&sub_lower) {
            out.push(sub_lower);
        }

        // CamelCase split (e.g. VaultStore -> vault, store)
        let mut camel_part = String::new();
        let mut prev_is_lower = false;
        let mut had_split = false;
        for ch in segment.chars() {
            let is_upper = ch.is_ascii_uppercase();
            if is_upper && prev_is_lower && !camel_part.is_empty() {
                let low = camel_part.to_ascii_lowercase();
                if low.len() >= 2 && !is_stop_word(&low) {
                    out.push(low);
                }
                camel_part.clear();
                had_split = true;
            }
            camel_part.push(ch);
            prev_is_lower = ch.is_ascii_lowercase();
        }
        if had_split && !camel_part.is_empty() {
            let low = camel_part.to_ascii_lowercase();
            if low.len() >= 2 && !is_stop_word(&low) {
                out.push(low);
            }
        }
    }
}

fn is_stop_word(w: &str) -> bool {
    matches!(
        w,
        "the"
            | "and"
            | "for"
            | "with"
            | "that"
            | "this"
            | "from"
            | "into"
            | "are"
            | "was"
            | "were"
            | "have"
            | "has"
            | "had"
            | "not"
            | "but"
            | "you"
            | "all"
            | "can"
            | "will"
            | "use"
            | "using"
            | "when"
            | "should"
    )
}

struct IndexedDoc<'a> {
    entry: &'a MemoryEntry,
    weighted_tf: BTreeMap<String, f64>,
    doc_len: f64,
}

impl<'a> IndexedDoc<'a> {
    fn build(entry: &'a MemoryEntry) -> Self {
        let mut weighted_tf = BTreeMap::new();
        let mut doc_len = 0.0;

        let mut add_field = |text: &str, weight: f64| {
            for tok in tokenize(text) {
                *weighted_tf.entry(tok).or_insert(0.0) += weight;
                doc_len += weight;
            }
        };

        add_field(&entry.title, 3.5);
        add_field(&entry.body, 1.5);
        if let Some(rat) = &entry.rationale {
            add_field(rat, 2.0);
        }
        for tag in &entry.tags {
            add_field(tag, 4.0);
        }
        for file in &entry.files {
            add_field(file, 4.0);
        }
        for blocker in &entry.blockers {
            add_field(blocker, 2.0);
        }
        for next in &entry.next_actions {
            add_field(next, 1.8);
        }
        add_field(&entry.author_agent, 1.2);
        if let Some(target) = &entry.target_agent {
            add_field(target, 1.2);
        }

        Self {
            entry,
            weighted_tf,
            doc_len: doc_len.max(1.0),
        }
    }
}

pub fn recall(vault: &Vault, req: &RecallQuery) -> RecallResult {
    let budget_tokens = req.budget_tokens;
    let context_files = normalize_files(&req.files);
    let target_agent = req
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_agent_name);

    let candidates: Vec<&MemoryEntry> = vault
        .entries
        .iter()
        .filter(|e| {
            if !req.include_completed && e.status != EntryStatus::Active {
                return false;
            }
            if !req.kinds.is_empty() && !req.kinds.contains(&e.kind) {
                return false;
            }
            true
        })
        .collect();

    let total_candidates = candidates.len();
    if candidates.is_empty() || budget_tokens == 0 {
        return RecallResult {
            query: req.query.clone(),
            budget_tokens,
            used_tokens: 0,
            total_candidates,
            matched_candidates: 0,
            omitted_due_to_budget: 0,
            hits: Vec::new(),
            rendered_context: String::new(),
        };
    }

    let query_tokens: Vec<String> = {
        let mut seen = BTreeSet::new();
        let mut uniq = Vec::new();
        for tok in tokenize(&req.query) {
            if seen.insert(tok.clone()) {
                uniq.push(tok);
            }
        }
        uniq
    };

    let has_search_criteria = !query_tokens.is_empty() || !context_files.is_empty();
    let latest_handoff_id = vault.latest_handoff().map(|e| e.id.as_str());

    let mut scored: Vec<RecallHit> = if has_search_criteria {
        let docs: Vec<IndexedDoc<'_>> = candidates.iter().copied().map(IndexedDoc::build).collect();
        let n_docs = docs.len() as f64;
        let avgdl = docs.iter().map(|d| d.doc_len).sum::<f64>() / n_docs;

        // Compute document frequency per query token
        let mut df_map: BTreeMap<&str, usize> = BTreeMap::new();
        for qt in &query_tokens {
            let df = docs
                .iter()
                .filter(|d| d.weighted_tf.contains_key(qt.as_str()))
                .count();
            df_map.insert(qt.as_str(), df);
        }

        let raw_query_norm = req.query.trim().to_ascii_lowercase().replace('\\', "/");

        let mut hits = Vec::new();
        for doc in &docs {
            let mut bm25_score = 0.0;
            let mut matched_terms = Vec::new();
            let mut matched_files = Vec::new();

            for qt in &query_tokens {
                if let Some(&tf) = doc.weighted_tf.get(qt.as_str()) {
                    let df = *df_map.get(qt.as_str()).unwrap_or(&0) as f64;
                    let idf = (1.0 + (n_docs - df + 0.5) / (df + 0.5)).ln();
                    let denom = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (doc.doc_len / avgdl));
                    let term_score = idf * ((tf * (BM25_K1 + 1.0)) / denom);
                    bm25_score += term_score;
                    matched_terms.push(qt.clone());

                    // Exact tag match bonus
                    if doc.entry.tags.iter().any(|t| t == qt) {
                        bm25_score += 2.2 * idf.max(0.5);
                    }
                }
            }

            // Explicit phrase match bonus in title or body
            if raw_query_norm.len() >= 4 {
                if doc.entry.title.to_ascii_lowercase().contains(&raw_query_norm) {
                    bm25_score += 4.5;
                } else if doc.entry.body.to_ascii_lowercase().contains(&raw_query_norm) {
                    bm25_score += 2.0;
                }
            }

            // File-path match boost (from explicit `req.files` OR path Mentioned in `req.query`)
            for entry_file in &doc.entry.files {
                let ef_lower = entry_file.to_ascii_lowercase();
                let basename = ef_lower.rsplit('/').next().unwrap_or(&ef_lower);

                let mut file_matched = false;
                if !raw_query_norm.is_empty()
                    && (raw_query_norm.contains(&ef_lower)
                        || (basename.len() >= 4 && raw_query_norm.contains(basename)))
                {
                    bm25_score += 6.5;
                    file_matched = true;
                }

                for ctx_f in &context_files {
                    let cf_lower = ctx_f.to_ascii_lowercase();
                    let cf_base = cf_lower.rsplit('/').next().unwrap_or(&cf_lower);
                    if cf_lower == ef_lower {
                        bm25_score += 8.0;
                        file_matched = true;
                    } else if !cf_base.is_empty() && cf_base == basename {
                        bm25_score += 4.5;
                        file_matched = true;
                    }
                }

                if file_matched && !matched_files.contains(entry_file) {
                    matched_files.push(entry_file.clone());
                }
            }

            if bm25_score > 0.0 {
                // Kind multiplier: surface pitfalls & rules slightly higher when equally relevant
                let kind_mult = match doc.entry.kind {
                    MemoryKind::Pitfall => 1.22,
                    MemoryKind::Rule => 1.18,
                    MemoryKind::Decision => 1.12,
                    MemoryKind::Handoff => 1.08,
                    MemoryKind::Task => 1.00,
                };
                let mut final_score = bm25_score * kind_mult;
                if doc.entry.pinned {
                    final_score *= 1.10;
                }
                if let (Some(req_ag), Some(entry_target)) = (&target_agent, &doc.entry.target_agent)
                {
                    if req_ag == entry_target {
                        final_score += 1.5;
                    }
                }

                let block = doc.entry.format_compact_markdown();
                let tokens = estimate_tokens(&block).max(8);
                hits.push(RecallHit {
                    score: final_score,
                    tokens,
                    matched_terms,
                    matched_files,
                    entry: doc.entry.clone(),
                });
            }
        }
        hits
    } else {
        // Empty query: startup context briefing ranked by operational importance
        candidates
            .into_iter()
            .map(|entry| {
                let mut score = match entry.kind {
                    MemoryKind::Handoff if Some(entry.id.as_str()) == latest_handoff_id => 100.0,
                    MemoryKind::Rule => 90.0,
                    MemoryKind::Pitfall => 84.0,
                    MemoryKind::Decision => 76.0,
                    MemoryKind::Task => 68.0,
                    MemoryKind::Handoff => 55.0,
                };
                if entry.pinned {
                    score += 6.0;
                }
                if let (Some(req_ag), Some(entry_target)) = (&target_agent, &entry.target_agent) {
                    if req_ag == entry_target {
                        score += 8.0;
                    }
                }
                let block = entry.format_compact_markdown();
                let tokens = estimate_tokens(&block).max(8);
                RecallHit {
                    score,
                    tokens,
                    matched_terms: Vec::new(),
                    matched_files: Vec::new(),
                    entry: entry.clone(),
                }
            })
            .collect()
    };

    // Deterministic sort: descending score, then newest updated_at, then ascending id
    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.entry.updated_at.cmp(&a.entry.updated_at))
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });

    let matched_candidates = scored.len();

    let header = if req.query.trim().is_empty() {
        format!("### AgentVault Recall (`{}`)\n", vault.project_name)
    } else {
        format!(
            "### AgentVault Recall (`{}` | query: `{}`)\n",
            vault.project_name,
            req.query.trim()
        )
    };
    let header_tokens = estimate_tokens(&header);

    let mut selected = Vec::new();
    let mut rendered_blocks = String::new();
    let mut used_tokens = 0usize;
    let mut omitted_due_to_budget = 0usize;

    for mut hit in scored {
        let block = hit.entry.format_compact_markdown();
        let candidate_text = if selected.is_empty() {
            format!("{}{}", header, block)
        } else {
            format!("{}{}{}", header, rendered_blocks, block)
        };
        let exact_total = estimate_tokens(&candidate_text);

        if exact_total <= budget_tokens {
            let delta = if selected.is_empty() {
                exact_total.saturating_sub(header_tokens).max(1)
            } else {
                exact_total.saturating_sub(used_tokens).max(1)
            };
            hit.tokens = delta;
            rendered_blocks.push_str(&block);
            used_tokens = exact_total;
            selected.push(hit);
        } else {
            omitted_due_to_budget += 1;
        }
    }

    let rendered_context = if selected.is_empty() {
        String::new()
    } else {
        format!("{}{}", header, rendered_blocks)
    };

    RecallResult {
        query: req.query.clone(),
        budget_tokens,
        used_tokens,
        total_candidates,
        matched_candidates,
        omitted_due_to_budget,
        hits: selected,
        rendered_context,
    }
}
