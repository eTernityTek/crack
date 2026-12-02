//! Notes (on when the config has `[notes]` with a `dir`): search a folder of the user's markdown notes, and run
//! Python for arithmetic with the numbers written down first.
//!
//! Built for small local models, which do better with one search tool that returns the
//! right passage than with grep and glob. Configured with `[notes]`:
//!
//! ```toml
//! [notes]
//! dir = "~/notes"                         # the folder to search (relative to the project)
//! embed_url = "http://localhost:8091"     # an OpenAI-compatible embeddings server (optional)
//! k = 5                                   # passages per search
//! assistant = true                        # a short personal-assistant system prompt
//!
//! [provider.custom]                       # the local server (MAGE_BASE_URL)
//! max_output_tokens = 1536                # replies stop here (default 64000); a
//!                                         # stuck small model stops sooner
//! ```
//!
//! With `assistant = true` the system prompt is a short one for answering from notes,
//! memory and Python, in place of mage's coding-agent prompt: a few thousand tokens of
//! coding guidance cost a small model accuracy on questions about the user's own life.
//!
//! Each note is split into sections on its markdown headings; every section keeps the
//! note's title and the paragraph before its first heading, so facts stated once at the
//! top travel with every section. A search ranks sections by keywords (BM25) and, with
//! `embed_url`, by meaning (embeddings), and merges the two rankings (reciprocal rank
//! fusion). Section embeddings are kept in the data directory, so only new or changed
//! sections are embedded again.
//!
//! Notes go stale: a changelog says retention is now 14 days while the backups note,
//! written earlier, still says 7. Small models tend to answer from whichever they read
//! first. So dated log lines (`- 2026-09-14: retention changed ...`) are linked to the
//! older sections they most resemble, and a section is shown with its newer updates
//! under it. This needs embeddings; keyword-only search shows sections as they are.

use crate::providers::ToolSpec;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Sections taken from each ranking before they are merged.
const CANDIDATES: usize = 10;
/// Reciprocal rank fusion's damping constant.
const RRF_K: f64 = 60.0;
/// How similar a dated update and an older section must be to link them (cosine), and
/// how close to the update's best match other sections must come to be linked too.
const LINK_MIN: f32 = 0.45;
const LINK_SPREAD: f32 = 0.02;
/// Updates shown under one section.
const LINKS_SHOWN: usize = 2;
/// How long one embeddings request may take (the first one embeds every section).
const EMBED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// The notes folder; the tools are offered only when it is set.
    pub dir: Option<String>,
    /// An OpenAI-compatible server with `/v1/embeddings`; without it, search is by keyword.
    pub embed_url: Option<String>,
    /// Passages per search (default 5).
    pub k: Option<usize>,
    /// Use [`assistant_prompt`] as the system prompt.
    pub assistant: bool,
}

impl Settings {
    pub fn enabled(&self) -> bool {
        self.dir.is_some()
    }

    fn folder(&self, cwd: &Path) -> PathBuf {
        let dir = crate::config::expand_home(self.dir.as_deref().unwrap_or("."));
        if dir.is_absolute() {
            dir
        } else {
            cwd.join(dir)
        }
    }
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "search_notes".into(),
            description: "Search the user's personal notes (their setup, plans, documents, meetings, recipes, \
                contacts and so on). Returns the best-matching sections, each headed by its file name. Use it for \
                any question about the user's own life or setup; read a whole note with `read` when a section \
                isn't enough."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {"query": {"type": "string", "description": "What you are looking for, in a few words"}},
                "required": ["query"]
            }),
        },
        ToolSpec {
            name: "run_python".into(),
            description: "Run Python and return what it prints. Use it for any arithmetic, counting or date math."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "plan": {"type": "string", "description": "First: the exact numbers you are using (quoted from \
                        the notes or the question) and the formula in words."},
                    "code": {"type": "string", "description": "Python source; print() the result."}
                },
                "required": ["plan", "code"]
            }),
        },
    ]
}

const ASSISTANT_PROMPT: &str = "\
You are a careful personal assistant running locally. You have tools; use them.

Where information lives:
- NOTES (`search_notes`, `read`): the user's own notes: their setup, plans, documents, meetings, \
contacts, health, home, recipes and so on. Do not edit them.
- MEMORY (`recall`, `remember`): small facts the user told you in past chats, such as preferences \
or names. Relevant ones are shown with the user's message.
- These are separate. If one comes back empty, check the other before saying you don't know.

Rules:
- For anything about the user's own setup, plans or preferences, look it up first. Never guess.
- If a search doesn't answer the question, search again with other words before answering.
- If notes disagree, prefer the most recent dated information and say so.
- Absence is not evidence: if the notes don't mention something, the answer is \"not recorded\", \
never \"it doesn't exist\" or \"none\".
- For any arithmetic, counting or date math, use `run_python`: fill in `plan` with the exact \
numbers from the notes or the question and the formula in words. Never invent a number. Report \
the number it prints exactly.
- When the user tells you something about themselves worth keeping, save it with `remember`.
- General knowledge you are sure of: answer directly without tools.
- Answer every part of the question, including all requested details, and cite the note file name.";

/// The system prompt with `assistant = true`: [`ASSISTANT_PROMPT`], today's date, and
/// the instruction files (AGENTS.md), which still apply.
pub fn assistant_prompt(instructions: &[crate::context::Instruction]) -> String {
    let mut out = format!(
        "{ASSISTANT_PROMPT}\n\nToday's date: {}\n",
        chrono::Local::now().format("%Y-%m-%d (%A)")
    );
    for instruction in instructions {
        out.push_str(&format!(
            "\nInstructions from: {}\n{}\n",
            instruction.path.display(),
            instruction.content.trim()
        ));
    }
    out
}

// ------------------------------------------------------------------ misquoted numbers

/// A number as written: digit groups joined by thousands separators or the spaces in a
/// phone number (groups of three after the first), and an optional decimal part.
static NUMBER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"\d+(?:[, \x{00A0}\x{202F}]\d{3})*(?:\.\d+)?").unwrap()
});

/// `text`'s numbers: (as written, digits only).
fn numbers(text: &str) -> Vec<(String, String)> {
    NUMBER
        .find_iter(text)
        .map(|m| {
            let digits: String = m
                .as_str()
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            (m.as_str().to_owned(), digits)
        })
        .collect()
}

/// Whether `a` becomes `b` with one character added, dropped or changed.
fn one_edit(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    match long.len() - short.len() {
        0 => {
            short
                .iter()
                .zip(long.iter())
                .filter(|(x, y)| x != y)
                .count()
                == 1
        }
        1 => {
            let start = short
                .iter()
                .zip(long.iter())
                .take_while(|(x, y)| x == y)
                .count();
            short[start..] == long[start + 1..]
        }
        _ => false,
    }
}

/// Small models copy numbers from tool results badly: Python prints 2216 and the answer
/// says 2,116; 1229 becomes 12,229. The numbers of four or more digits in `answer` that
/// appear nowhere in `evidence` but are one digit off a number that does, each with
/// those numbers (joined with "or"). Years are left alone (2027 next to 2026 is usually right).
pub fn misquoted_numbers(answer: &str, evidence: &str) -> Vec<(String, String)> {
    let known: Vec<String> = numbers(evidence).into_iter().map(|(_, d)| d).collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for (written, digits) in numbers(answer) {
        let count = digits.chars().filter(char::is_ascii_digit).count();
        let year = digits.len() == 4 && (digits.starts_with("19") || digits.starts_with("20"));
        if count < 4 || year || known.contains(&digits) || out.iter().any(|(w, _)| *w == written) {
            continue;
        }
        let mut near: Vec<&str> = known
            .iter()
            .filter(|k| k.len() >= 4 && one_edit(k, &digits))
            .map(String::as_str)
            .collect();
        near.sort_unstable();
        near.dedup();
        if !near.is_empty() {
            out.push((written, near.join(" or ")));
        }
    }
    out
}

/// Notes lookups (`search_notes`, `recall`) run in one turn; later ones are refused.
pub const LOOKUP_BUDGET: usize = 12;

/// Lookups whose answer doesn't change within a turn (file tools can: an edit comes
/// between two reads), so repeating one is a loop even with other calls in between
/// (mage's loop guard counts these per turn).
pub fn is_lookup(tool: &str) -> bool {
    matches!(tool, "search_notes" | "recall")
}

/// The shell command `run_python` runs (it goes through the same sandbox, permission
/// rules and timeout as `bash`, so `Bash(python3 *)` rules apply to it).
pub fn python_command(code: &str) -> String {
    // Single-quoted: the shell passes the code to Python exactly as written.
    format!("python3 -I -c '{}'", code.replace('\'', "'\\''"))
}

// ------------------------------------------------------------------ chunking

/// Sections of every markdown note under `dir`: (file name relative to `dir`, text).
pub fn chunks(dir: &Path) -> Vec<(String, String)> {
    let mut files: Vec<PathBuf> = walk(dir);
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let name = path
            .strip_prefix(dir)
            .unwrap_or(&path)
            .display()
            .to_string();
        out.extend(split(&text).into_iter().map(|t| (name.clone(), t)));
    }
    out
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        if hidden {
            continue;
        }
        if path.is_dir() {
            out.extend(walk(&path));
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
    out
}

/// One note's sections, each with the note's title and intro paragraph in front.
fn split(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut title, mut preamble, mut heading) = (String::new(), String::new(), String::new());
    let mut buf: Vec<&str> = Vec::new();
    let flush =
        |out: &mut Vec<String>, title: &str, preamble: &str, heading: &str, buf: &[&str]| {
            let body = buf.join("\n").trim().to_owned();
            if body.is_empty() {
                return;
            }
            // The intro chunk itself has no heading and doesn't repeat its own text.
            let intro = if heading.is_empty() { "" } else { preamble };
            let parts: Vec<&str> = [title, intro, heading, body.as_str()]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect();
            out.push(parts.join("\n"));
        };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# ") {
            flush(&mut out, &title, &preamble, &heading, &buf);
            title = format!("# {rest}");
            preamble.clear();
            heading.clear();
            buf.clear();
        } else if line.starts_with('#') {
            if heading.is_empty() {
                preamble = buf.join("\n").trim().to_owned();
            }
            flush(&mut out, &title, &preamble, &heading, &buf);
            heading = line.to_owned();
            buf.clear();
        } else {
            buf.push(line);
        }
    }
    flush(&mut out, &title, &preamble, &heading, &buf);
    out
}

// ------------------------------------------------------------------ dated updates

/// A dated log line: `- 2026-09-14: what changed`, with its indented continuation lines.
#[derive(Clone, Debug, PartialEq)]
struct Update {
    src: String,
    date: String,
    text: String,
}

static DATE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\b(20\d\d-[01]\d-[0-3]\d)\b").unwrap());
static LOG_LINE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"^[-*] (20\d\d-[01]\d-[0-3]\d):?\s+(.+)$").unwrap()
});

fn updates_in(src: &str, text: &str) -> Vec<Update> {
    let mut out: Vec<Update> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        if let Some(m) = LOG_LINE.captures(line) {
            out.push(Update {
                src: src.to_owned(),
                date: m[1].to_owned(),
                text: m[2].trim().to_owned(),
            });
            open = true;
        } else if open && line.starts_with("  ") && !line.trim().is_empty() {
            let last = out.last_mut().expect("open means there is one");
            last.text.push(' ');
            last.text.push_str(line.trim());
        } else {
            open = false;
        }
    }
    out
}

fn updates(dir: &Path) -> Vec<Update> {
    let mut files = walk(dir);
    files.sort();
    files
        .iter()
        .filter_map(|path| {
            let text = std::fs::read_to_string(path).ok()?;
            let name = path.strip_prefix(dir).unwrap_or(path).display().to_string();
            Some(updates_in(&name, &text))
        })
        .flatten()
        .collect()
}

/// The newest date a section mentions that isn't after `today` (future dates are
/// appointments and renewals, not when it was written).
fn written(text: &str, today: &str) -> Option<String> {
    DATE.find_iter(text)
        .map(|m| m.as_str())
        .filter(|d| *d <= today)
        .max()
        .map(str::to_owned)
}

/// For each section, the updates (indices into `updates`) that are newer than it and
/// most resemble it, best first.
fn links(
    updates: &[Update],
    update_vectors: &[Vec<f32>],
    chunks: &[(String, String)],
    chunk_vectors: &[Vec<f32>],
    today: &str,
) -> HashMap<usize, Vec<(f32, usize)>> {
    let written: Vec<Option<String>> = chunks.iter().map(|(_, t)| written(t, today)).collect();
    let mut out: HashMap<usize, Vec<(f32, usize)>> = HashMap::new();
    for (u, (update, uv)) in updates.iter().zip(update_vectors).enumerate() {
        if update.date.as_str() > today {
            continue;
        }
        let scored: Vec<(f32, usize)> = chunks
            .iter()
            .enumerate()
            .filter(|(i, (src, _))| {
                *src != update.src && written[*i].as_ref().is_none_or(|w| *w < update.date)
            })
            .map(|(i, _)| (cosine(uv, &chunk_vectors[i]), i))
            .collect();
        let Some(best) = scored.iter().map(|(s, _)| *s).reduce(f32::max) else {
            continue;
        };
        if best < LINK_MIN {
            continue;
        }
        for (score, i) in scored {
            if score >= best - LINK_SPREAD {
                out.entry(i).or_default().push((score, u));
            }
        }
    }
    for list in out.values_mut() {
        list.sort_by(|a, b| b.0.total_cmp(&a.0));
        list.truncate(LINKS_SHOWN);
    }
    out
}

// ------------------------------------------------------------------ keyword ranking

const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "do", "does", "for", "from", "has", "have",
    "how", "i", "in", "is", "it", "its", "me", "my", "of", "on", "or", "our", "the", "their",
    "this", "to", "was", "we", "what", "when", "where", "which", "who", "whom", "why", "will",
    "with", "you", "your",
];

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty() && !STOP.contains(t))
        .map(str::to_owned)
        .collect()
}

/// BM25 over the sections: indices of the matching ones, best first.
fn keyword_ranking(query: &str, chunks: &[(String, String)]) -> Vec<usize> {
    let mut q = tokens(query);
    q.sort();
    q.dedup();
    if q.is_empty() || chunks.is_empty() {
        return Vec::new();
    }
    let docs: Vec<HashMap<String, f64>> = chunks
        .iter()
        .map(|(src, text)| {
            let mut counts = HashMap::new();
            for t in tokens(&format!("{src} {text}")) {
                *counts.entry(t).or_insert(0.0) += 1.0;
            }
            counts
        })
        .collect();
    let n = docs.len() as f64;
    let len = |d: &HashMap<String, f64>| d.values().sum::<f64>();
    let avgdl = docs.iter().map(len).sum::<f64>() / n;
    let df: HashMap<&String, f64> = q
        .iter()
        .map(|t| (t, docs.iter().filter(|d| d.contains_key(t)).count() as f64))
        .collect();
    let mut scored: Vec<(f64, usize)> = docs
        .iter()
        .enumerate()
        .filter_map(|(i, d)| {
            let dl = len(d);
            let score: f64 = q
                .iter()
                .filter(|t| df[t] > 0.0)
                .map(|t| {
                    let idf = (1.0 + (n - df[t] + 0.5) / (df[t] + 0.5)).ln();
                    let tf = d.get(t).copied().unwrap_or(0.0);
                    idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * dl / avgdl))
                })
                .sum();
            (score > 0.0).then_some((score, i))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, i)| i).collect()
}

// ------------------------------------------------------------------ embeddings

/// Section embeddings by the hash of their prompt, loaded from disk once.
static CACHE: Mutex<Option<HashMap<String, Vec<f32>>>> = Mutex::new(None);

fn cache_path() -> PathBuf {
    crate::config::data_dir().join("notes-embeddings.json")
}

// EmbeddingGemma's prompt formats (other embedding models ignore the prefixes well).
fn doc_prompt(src: &str, text: &str) -> String {
    format!("title: {src} | text: {text}")
}

fn query_prompt(query: &str) -> String {
    format!("task: search result | query: {query}")
}

async fn embed(
    http: &reqwest::Client,
    url: &str,
    inputs: &[String],
) -> anyhow::Result<Vec<Vec<f32>>> {
    let reply: Value = http
        .post(format!("{}/v1/embeddings", url.trim_end_matches('/')))
        .json(&json!({ "input": inputs }))
        .timeout(EMBED_TIMEOUT)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut data: Vec<&Value> = reply["data"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("the embeddings server sent no data"))?
        .iter()
        .collect();
    data.sort_by_key(|d| d["index"].as_u64().unwrap_or(0));
    Ok(data
        .iter()
        .map(|d| {
            d["embedding"]
                .as_array()
                .map(|v| {
                    v.iter()
                        .filter_map(Value::as_f64)
                        .map(|x| x as f32)
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect())
}

/// Embeddings for document prompts, from the cache or the server.
async fn vectors(
    http: &reqwest::Client,
    url: &str,
    prompts: Vec<String>,
) -> anyhow::Result<Vec<Vec<f32>>> {
    let keys: Vec<String> = prompts
        .iter()
        .map(|p| hex::encode(Sha256::digest(p.as_bytes())))
        .collect();
    let mut cache = {
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get_or_insert_with(|| {
                std::fs::read_to_string(cache_path())
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or_default()
            })
            .clone()
    };
    let missing: Vec<usize> = (0..keys.len())
        .filter(|&i| !cache.contains_key(&keys[i]))
        .collect();
    if !missing.is_empty() {
        let inputs: Vec<String> = missing.iter().map(|&i| prompts[i].clone()).collect();
        for (&i, v) in missing.iter().zip(embed(http, url, &inputs).await?) {
            cache.insert(keys[i].clone(), v);
        }
        let path = cache_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&path, serde_json::to_string(&cache)?);
        *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(cache.clone());
    }
    Ok(keys.iter().map(|k| cache[k].clone()).collect())
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm = |v: &[f32]| {
        v.iter()
            .map(|x| x * x)
            .sum::<f32>()
            .sqrt()
            .max(f32::EPSILON)
    };
    dot / (norm(a) * norm(b))
}

// ------------------------------------------------------------------ the tool

/// Merges rankings with reciprocal rank fusion: indices, best first.
fn fuse(rankings: &[Vec<usize>]) -> Vec<usize> {
    let mut score: HashMap<usize, f64> = HashMap::new();
    for ranking in rankings {
        for (rank, &i) in ranking.iter().enumerate() {
            *score.entry(i).or_insert(0.0) += 1.0 / (RRF_K + rank as f64);
        }
    }
    let mut out: Vec<usize> = score.keys().copied().collect();
    out.sort_by(|a, b| score[b].total_cmp(&score[a]).then(a.cmp(b)));
    out
}

pub async fn search(
    input: &Value,
    settings: &Settings,
    cwd: &Path,
    http: &reqwest::Client,
) -> anyhow::Result<String> {
    let query = input["query"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing query"))?;
    let k = settings.k.unwrap_or(5).max(1);
    let dir = settings.folder(cwd);
    let chunks = chunks(&dir);
    if chunks.is_empty() {
        return Ok(format!("No notes found in {}.", dir.display()));
    }
    let mut rankings = vec![keyword_ranking(query, &chunks)];
    let mut linked = HashMap::new();
    let mut dated = Vec::new();
    let mut note = String::new();
    if let Some(url) = &settings.embed_url {
        // Without the embeddings server, search still works, by keyword.
        match by_meaning(http, url, query, &dir, &chunks).await {
            Ok((ranking, links, updates)) => {
                rankings.push(ranking);
                linked = links;
                dated = updates;
            }
            Err(e) => {
                tracing::warn!("notes: embeddings server {url}: {e:#}");
                note = "\n\n(Keyword matches only: the embeddings server did not answer.)".into();
            }
        }
    }
    for ranking in &mut rankings {
        ranking.truncate(CANDIDATES);
    }
    let best = fuse(&rankings);
    if best.is_empty() {
        return Ok("No results.".into());
    }
    Ok(best
        .into_iter()
        .take(k)
        .map(|i| {
            let mut out = format!("[{}]\n{}", chunks[i].0, chunks[i].1);
            for &(_, u) in linked.get(&i).into_iter().flatten() {
                let update: &Update = &dated[u];
                out.push_str(&format!(
                    "\n(Newer, in {} on {}: {})",
                    update.src, update.date, update.text
                ));
            }
            out
        })
        .collect::<Vec<_>>()
        .join("\n\n")
        + &note)
}

/// Sections ranked by meaning, each section's newer updates, and the updates.
async fn by_meaning(
    http: &reqwest::Client,
    url: &str,
    query: &str,
    dir: &Path,
    chunks: &[(String, String)],
) -> anyhow::Result<(Vec<usize>, HashMap<usize, Vec<(f32, usize)>>, Vec<Update>)> {
    let vectors = vectors(
        http,
        url,
        chunks.iter().map(|(s, t)| doc_prompt(s, t)).collect(),
    )
    .await?;
    let dated = updates(dir);
    let mut linked = HashMap::new();
    if !dated.is_empty() {
        let prompts = dated
            .iter()
            .map(|u| doc_prompt(&u.src, &format!("{}: {}", u.date, u.text)))
            .collect();
        let update_vectors = self::vectors(http, url, prompts).await?;
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        linked = links(&dated, &update_vectors, chunks, &vectors, &today);
    }
    let q = embed(http, url, &[query_prompt(query)])
        .await?
        .pop()
        .unwrap_or_default();
    let mut dense: Vec<(f32, usize)> = vectors
        .iter()
        .enumerate()
        .map(|(i, v)| (cosine(&q, v), i))
        .collect();
    dense.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok((dense.into_iter().map(|(_, i)| i).collect(), linked, dated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_keep_the_title_and_intro() {
        let note =
            "# Car\n\nAt 91,000 km.\n\n## Servicing\nEvery 15,000 km.\n\n## Paperwork\nRego due.\n";
        let parts = split(note);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "# Car\nAt 91,000 km.");
        assert_eq!(
            parts[1],
            "# Car\nAt 91,000 km.\n## Servicing\nEvery 15,000 km."
        );
        assert!(parts[2].starts_with("# Car\nAt 91,000 km.\n## Paperwork"));
    }

    #[test]
    fn keywords_rank_the_matching_section_first() {
        let chunks = vec![
            ("a.md".into(), "# Services\nGrafana on port 3000".into()),
            (
                "b.md".into(),
                "# Services\nHalcyon ingest listens on port 7431".into(),
            ),
            ("c.md".into(), "# Sourdough\n72% hydration".into()),
        ];
        assert_eq!(keyword_ranking("Halcyon port", &chunks)[0], 1);
        // Stopwords alone match nothing.
        assert!(keyword_ranking("what is the", &chunks).is_empty());
    }

    #[test]
    fn fusion_prefers_what_both_rankings_agree_on() {
        assert_eq!(fuse(&[vec![1, 2, 3], vec![2, 1, 3]])[..2], [1, 2]);
        assert_eq!(fuse(&[vec![5], vec![4, 5]])[0], 5);
    }

    #[test]
    fn python_code_is_passed_through_unchanged() {
        let code = "print('it\\'s')\nprint(\"ok\")";
        let command = python_command(code);
        // The same shell the `bash` tool runs in: on Windows, plain `bash` is WSL's launcher.
        let argv = crate::procs::shell_argv(&format!(
            "printf %s {}",
            command.trim_start_matches("python3 -I -c ")
        ));
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), code);
    }

    #[test]
    fn assistant_prompt_keeps_instruction_files() {
        let instructions = [crate::context::Instruction {
            path: PathBuf::from("/notes/AGENTS.md"),
            content: "  Call me Sam.\n".into(),
        }];
        let prompt = assistant_prompt(&instructions);
        assert!(prompt.starts_with("You are a careful personal assistant"));
        assert!(prompt.contains("Today's date: "));
        assert!(prompt.ends_with("Instructions from: /notes/AGENTS.md\nCall me Sam.\n"));
        assert!(!prompt.contains("coding agent"));
    }

    #[test]
    fn numbers_one_digit_off_the_evidence_are_misquoted() {
        let evidence = "Current total: 2146\nNew total: 2216\n1229\n\
            Electrician: Bright Spark Electrical, 0400 555 777. Done 2026-05-20.";
        let found = misquoted_numbers(
            "New total $2,116 (was $2,146). There are 12,229 primes. Call 04 000 555 777.",
            evidence,
        );
        assert_eq!(
            found,
            vec![
                ("2,116".to_owned(), "2146 or 2216".to_owned()),
                ("12,229".to_owned(), "1229".to_owned()),
                ("04 000 555 777".to_owned(), "0400555777".to_owned()),
            ]
        );
        // Copied right, formatted differently, worked out, or a year: all fine.
        assert!(
            misquoted_numbers(
                "$2,216, 0400 555 777, 2,146 + 70, 7,431 km, in 2027.",
                evidence
            )
            .is_empty()
        );
        assert!(one_edit("1229", "12229") && one_edit("2216", "2116") && !one_edit("2216", "2161"));
    }

    #[test]
    fn dated_log_lines_are_updates() {
        let note = "# Changelog\n\n- 2026-09-14: Retention changed: now 14 daily\n  and 8 weekly.\n- 2026-11-20: Grafana moved to 3001.\nNot a log line.\n";
        let found = updates_in("changelog.md", note);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].date, "2026-09-14");
        assert_eq!(
            found[0].text,
            "Retention changed: now 14 daily and 8 weekly."
        );
        assert_eq!(found[1].text, "Grafana moved to 3001.");
    }

    #[test]
    fn updates_link_to_older_similar_sections_only() {
        let chunks: Vec<(String, String)> = vec![
            (
                "backups.md".into(),
                "# Backups (written 2025-04-02)\nkeep 7 daily".into(),
            ),
            ("services.md".into(), "# Services\nGrafana on 3000".into()),
            (
                "later.md".into(),
                "# Meeting 2026-10-01\nkeep 7 daily".into(),
            ),
            ("bread.md".into(), "# Bread\n72%".into()),
        ];
        let updates = vec![Update {
            src: "changelog.md".into(),
            date: "2026-09-14".into(),
            text: "now keep 14 daily".into(),
        }];
        // The update resembles backups.md and later.md equally; later.md was written
        // after it, so only backups.md is linked. bread.md is too far off.
        let chunk_vectors = vec![
            vec![1.0, 0.0],
            vec![0.0, 1.0],
            vec![1.0, 0.0],
            vec![0.3, 1.0],
        ];
        let found = links(
            &updates,
            &[vec![1.0, 0.1]],
            &chunks,
            &chunk_vectors,
            "2026-11-29",
        );
        assert_eq!(found.keys().copied().collect::<Vec<_>>(), vec![0]);
        // Future dates don't make a section newer.
        assert_eq!(
            written("renews 2027-01-15, done 2026-05-20", "2026-11-29").as_deref(),
            Some("2026-05-20")
        );
    }

    #[tokio::test]
    async fn search_without_embeddings_uses_keywords() {
        let dir = std::env::temp_dir().join(format!("mage-notes-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("services.md"),
            "# Services\n## Halcyon\nPort 7431.\n",
        )
        .unwrap();
        std::fs::write(dir.join("bread.md"), "# Bread\n72% hydration.\n").unwrap();
        let settings = Settings {
            dir: Some(dir.display().to_string()),
            embed_url: None,
            k: Some(1),
            ..Default::default()
        };
        let out = search(
            &json!({"query": "halcyon port"}),
            &settings,
            &dir,
            &reqwest::Client::new(),
        )
        .await
        .unwrap();
        assert_eq!(out, "[services.md]\n# Services\n## Halcyon\nPort 7431.");

        // An embeddings server that isn't there: keyword results, and a note saying so.
        let down = Settings {
            embed_url: Some("http://127.0.0.1:9".into()),
            ..settings
        };
        let out = search(
            &json!({"query": "halcyon port"}),
            &down,
            &dir,
            &reqwest::Client::new(),
        )
        .await
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.starts_with(
            "[services.md]\n# Services\n## Halcyon\nPort 7431.\n\n(Keyword matches only"
        ));
    }
}
