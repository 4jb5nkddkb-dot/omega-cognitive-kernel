//! Repository context discovery and relevance-ranked bounded file loading for `--goal`.

use crate::reasoning::{
    ReasoningRequest, ReasoningRole, ReasoningRouter, SchemaFieldType, StructuredSchema,
};
use crate::repo_fix::{GitRepoHandler, RepoSearchMatch, DEFAULT_MAX_LIST_ENTRIES};
use crate::repo_map::{build_repo_map_with_handler, RepoMapOptions};
use omega_core::{OmegaError, Result};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::Path;

/// Maximum number of repository source files loaded into the synthesis prompt.
pub(in crate::runner) const MAX_AUTO_SCAN_FILES: usize = 12;
/// Maximum total source bytes injected into the synthesis planning prompt.
const MAX_AUTO_SCAN_TOTAL_BYTES: usize = 32 * 1024;
/// Maximum bytes read from a single auto-scanned source file.
const MAX_AUTO_SCAN_SINGLE_FILE_BYTES: usize = 8 * 1024;
/// Maximum UTF-8 bytes reserved for the compact Repo Map injected into `--goal` prompts.
const MAX_GOAL_REPO_MAP_BYTES: usize = 6 * 1024;
/// Maximum search queries executed during Stage 1 exploration.
const MAX_EXPLORATION_QUERIES: usize = 4;
/// Maximum matches collected per Stage 1 exploration query.
const MAX_EXPLORATION_MATCHES_PER_QUERY: usize = 15;

#[derive(Debug, Default, Deserialize)]
struct ExplorationSelection {
    #[serde(default)]
    inspect_files: Vec<String>,
    #[serde(default)]
    search_queries: Vec<String>,
}

pub(super) struct GoalContext {
    pub(super) files: Vec<(String, String)>,
    pub(super) search_hits: Vec<RepoSearchMatch>,
    pub(super) repo_map_rendered: String,
}

pub(super) fn collect_goal_context(
    handler: &GitRepoHandler,
    router: &ReasoningRouter,
    objective: &str,
    repro_output: &str,
    explicit_files: &[String],
    subdir: Option<&str>,
) -> Result<GoalContext> {
    if !explicit_files.is_empty() {
        let files = load_bounded_files(handler, explicit_files, true)?;
        return Ok(GoalContext {
            files,
            search_hits: Vec::new(),
            repo_map_rendered: String::new(),
        });
    }

    let all_files = handler.list_files(subdir, DEFAULT_MAX_LIST_ENTRIES)?;
    if all_files.is_empty() {
        return Ok(GoalContext {
            files: Vec::new(),
            search_hits: Vec::new(),
            repo_map_rendered: String::new(),
        });
    }

    // Small-repo fast path: load all files directly (relevance-ranked) in 0 extra LLM turns.
    if all_files.len() <= MAX_AUTO_SCAN_FILES {
        let ranked = rank_files_by_relevance(&all_files, objective, repro_output);
        let files = load_bounded_files(handler, &ranked, false)?;
        return Ok(GoalContext {
            files,
            search_hits: Vec::new(),
            repo_map_rendered: String::new(),
        });
    }

    // Medium/large-repo Stage 1 exploration: build a focused symbol Repo Map so the Planner
    // sees cross-file symbols and definitions before selecting files + search queries.
    let map_opts = RepoMapOptions {
        subdir: subdir.map(ToString::to_string),
        focus_text: Some(format!("{objective}\n{repro_output}")),
        max_files: 40,
        max_symbols_per_file: 12,
        max_bytes: MAX_GOAL_REPO_MAP_BYTES,
        max_scan_files: DEFAULT_MAX_LIST_ENTRIES,
    };
    let repo_map = build_repo_map_with_handler(handler, &map_opts).ok();
    let repo_map_rendered = repo_map
        .as_ref()
        .map(|m| m.rendered.clone())
        .unwrap_or_default();
    let repo_map_section = if repo_map_rendered.is_empty() {
        String::new()
    } else {
        format!(
            "\nRepository symbol map (ranked by cross-file references & relevance):\n{repo_map_rendered}\n"
        )
    };

    let file_tree_preview = all_files.join("\n");
    let explore_schema = StructuredSchema::object("goal_exploration_plan")
        .require("inspect_files", SchemaFieldType::Array);
    let explore_request = ReasoningRequest {
        role: ReasoningRole::Planner,
        system_prompt: concat!(
            "You are Stage 1 of a bounded code bug-fixing planner. ",
            "Given the repository symbol map, file list, objective, and failing test output, select the most ",
            "relevant files to inspect and optional literal search queries to run. ",
            "Return ONLY a valid JSON object of the form ",
            "{\"inspect_files\":[\"path/a.py\"],\"search_queries\":[\"symbol_name\"]}. ",
            "Pick at most 8 files from the listed repository paths and at most 4 short search queries."
        )
        .into(),
        user_prompt: format!(
            "Objective: {objective}\nTest output:\n{repro_output}\n{repo_map_section}\nRepository files ({} total):\n{file_tree_preview}\n",
            all_files.len()
        ),
        repair_feedback: None,
    };

    let selection: ExplorationSelection =
        match router.complete_structured(&explore_request, &explore_schema) {
            Ok((val, _cost)) => serde_json::from_value(val).unwrap_or_default(),
            Err(_) => ExplorationSelection::default(),
        };

    let mut search_hits = Vec::new();
    let mut candidate_paths = Vec::new();
    let mut seen = BTreeSet::new();

    for rel in selection
        .inspect_files
        .into_iter()
        .take(MAX_AUTO_SCAN_FILES)
    {
        if handler.resolve_safe_path(&rel).is_ok() && seen.insert(rel.clone()) {
            candidate_paths.push(rel);
        }
    }

    for query in selection
        .search_queries
        .into_iter()
        .filter(|q| !q.trim().is_empty())
        .take(MAX_EXPLORATION_QUERIES)
    {
        if let Ok(hits) =
            handler.search_repo(&query, subdir, MAX_EXPLORATION_MATCHES_PER_QUERY, false)
        {
            for hit in hits {
                if seen.insert(hit.relative_path.clone()) {
                    candidate_paths.push(hit.relative_path.clone());
                }
                search_hits.push(hit);
            }
        }
    }

    // Backfill remaining slots using Repo Map symbol/centrality ranking first, then filename relevance.
    if let Some(ref map) = repo_map {
        for entry in &map.entries {
            if candidate_paths.len() >= MAX_AUTO_SCAN_FILES {
                break;
            }
            if seen.insert(entry.relative_path.clone()) {
                candidate_paths.push(entry.relative_path.clone());
            }
        }
    }
    for rel in rank_files_by_relevance(&all_files, objective, repro_output) {
        if candidate_paths.len() >= MAX_AUTO_SCAN_FILES {
            break;
        }
        if seen.insert(rel.clone()) {
            candidate_paths.push(rel);
        }
    }

    candidate_paths.truncate(MAX_AUTO_SCAN_FILES);
    let files = load_bounded_files(handler, &candidate_paths, false)?;
    Ok(GoalContext {
        files,
        search_hits,
        repo_map_rendered,
    })
}

fn rank_files_by_relevance(
    all_files: &[String],
    objective: &str,
    repro_output: &str,
) -> Vec<String> {
    let combined = format!("{objective}\n{repro_output}").to_lowercase();
    let tokens: Vec<&str> = combined
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|t| t.len() >= 3)
        .collect();

    let mut scored: Vec<(usize, &String)> = all_files
        .iter()
        .map(|rel| {
            let rel_lower = rel.to_lowercase();
            let mut score = 0usize;
            if combined.contains(&rel_lower) {
                score += 100;
            }
            if let Some(file_name) = Path::new(rel).file_name().and_then(|n| n.to_str()) {
                let name_lower = file_name.to_lowercase();
                if name_lower.len() >= 3 && combined.contains(&name_lower) {
                    score += 50;
                }
            }
            for tok in &tokens {
                if rel_lower.contains(tok) {
                    score += 5;
                }
            }
            (score, rel)
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored.into_iter().map(|(_, rel)| rel.clone()).collect()
}

fn load_bounded_files(
    handler: &GitRepoHandler,
    paths: &[String],
    strict: bool,
) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut total_bytes = 0usize;
    for rel in paths {
        let safe = match handler.resolve_safe_path(rel) {
            Ok(p) => p,
            Err(err) if strict => return Err(err),
            Err(_) => continue,
        };
        let content = match read_bounded_utf8(&safe, MAX_AUTO_SCAN_SINGLE_FILE_BYTES) {
            Ok(c) => c,
            Err(err) if strict => return Err(err),
            Err(_) => continue,
        };
        if total_bytes.saturating_add(content.len()) > MAX_AUTO_SCAN_TOTAL_BYTES && !out.is_empty()
        {
            break;
        }
        total_bytes = total_bytes.saturating_add(content.len());
        out.push((rel.clone(), content));
        if out.len() >= MAX_AUTO_SCAN_FILES || total_bytes >= MAX_AUTO_SCAN_TOTAL_BYTES {
            break;
        }
    }
    Ok(out)
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Result<String> {
    let file = fs::File::open(path).map_err(|err| {
        OmegaError::Persist(format!("failed to open '{}': {err}", path.display()))
    })?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64)
        .read_to_end(&mut buf)
        .map_err(|err| {
            OmegaError::Persist(format!("failed to read '{}': {err}", path.display()))
        })?;
    String::from_utf8(buf).map_err(|err| {
        OmegaError::Config(format!(
            "file '{}' is not valid UTF-8: {err}",
            path.display()
        ))
    })
}
