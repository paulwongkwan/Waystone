use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct SearchCandidate<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub tags: &'a [String],
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub id: String,
    pub score: f64,
}

/// Tokenizes identifiers and prose cleanly (`foo_bar/baz-qux` -> `["foo", "bar", "baz", "qux"]`).
pub fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect()
}

fn trigrams(s: &str) -> HashSet<String> {
    let lower = s.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    if chars.len() < 3 {
        let mut set = HashSet::new();
        if !lower.is_empty() {
            set.insert(lower);
        }
        return set;
    }
    chars.windows(3).map(|w| w.iter().collect()).collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

fn is_stop_word(tok: &str) -> bool {
    matches!(
        tok,
        "a" | "an"
            | "the"
            | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "to"
            | "for"
            | "of"
            | "in"
            | "on"
            | "at"
            | "by"
            | "with"
            | "and"
            | "or"
            | "not"
            | "no"
            | "none"
            | "nothing"
            | "match"
            | "matches"
            | "matching"
            | "please"
            | "can"
            | "you"
            | "this"
            | "that"
            | "it"
            | "all"
            | "tool"
            | "tools"
            | "mcp"
    )
}

/// Pure-Rust hybrid BM25 + exact/prefix boost + trigram similarity ranker.
/// Ties are broken deterministically on `id ASC`.
pub fn rank_documents(
    query: &str,
    docs: &[SearchCandidate<'_>],
    limit: usize,
) -> Vec<SearchHit> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut all: Vec<SearchHit> = docs
            .iter()
            .map(|d| SearchHit {
                id: d.id.to_string(),
                score: 1.0,
            })
            .collect();
        all.sort_by(|a, b| a.id.cmp(&b.id));
        all.truncate(limit);
        return all;
    }

    let q_lower = trimmed.to_lowercase();
    let q_tokens = tokenize(trimmed);
    let meaningful_tokens: Vec<&String> = {
        let non_stop: Vec<&String> = q_tokens.iter().filter(|t| !is_stop_word(t)).collect();
        if non_stop.is_empty() {
            q_tokens.iter().collect()
        } else {
            non_stop
        }
    };
    let q_trigrams = trigrams(&q_lower);
    let n_docs = docs.len().max(1) as f64;

    // Document frequency for BM25 IDF across name + description + tags.
    let mut df: HashMap<String, usize> = HashMap::new();
    let mut doc_tokens: Vec<Vec<String>> = Vec::with_capacity(docs.len());
    let mut total_len = 0usize;

    for d in docs {
        let mut toks = tokenize(d.name);
        toks.extend(tokenize(d.description));
        for t in d.tags {
            toks.extend(tokenize(t));
        }
        total_len += toks.len();
        let uniq: HashSet<&String> = toks.iter().collect();
        for u in uniq {
            *df.entry(u.clone()).or_insert(0) += 1;
        }
        doc_tokens.push(toks);
    }

    let avg_dl = (total_len as f64 / n_docs).max(1.0);
    let k1 = 1.2;
    let b = 0.75;

    let mut hits = Vec::new();
    for (idx, d) in docs.iter().enumerate() {
        let toks = &doc_tokens[idx];
        let dl = toks.len().max(1) as f64;
        let mut tf_map: HashMap<&str, usize> = HashMap::new();
        for tok in toks {
            *tf_map.entry(tok.as_str()).or_insert(0) += 1;
        }

        let mut score = 0.0;
        let mut matched_meaningful = 0usize;
        for qt in &q_tokens {
            let tf = *tf_map.get(qt.as_str()).unwrap_or(&0) as f64;
            if tf > 0.0 {
                let doc_freq = *df.get(qt).unwrap_or(&1) as f64;
                let idf = ((n_docs - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
                let bm25 = idf * ((tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * (dl / avg_dl))));
                score += bm25;
                if meaningful_tokens.iter().any(|m| m.as_str() == qt.as_str()) {
                    matched_meaningful += 1;
                }
            }
        }

        let name_lower = d.name.to_lowercase();
        let id_lower = d.id.to_lowercase();
        let desc_lower = d.description.to_lowercase();

        if name_lower == q_lower || id_lower == q_lower {
            score += 10.0;
        } else if name_lower.starts_with(&q_lower) || id_lower.contains(&q_lower) {
            score += 4.5;
        } else if desc_lower.contains(&q_lower) {
            score += 2.0;
        } else {
            for mt in &meaningful_tokens {
                if name_lower.contains(mt.as_str()) || id_lower.contains(mt.as_str()) {
                    matched_meaningful += 1;
                    score += 0.75;
                }
            }
        }

        let sim = jaccard(&q_trigrams, &trigrams(&name_lower));
        if sim > 0.15 {
            score += sim * 2.5;
        }

        let has_strong_match = matched_meaningful > 0 || (sim > 0.25 && score >= 0.5);
        if has_strong_match && score > 0.0 {
            hits.push(SearchHit {
                id: d.id.to_string(),
                score,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    hits.truncate(limit);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_exact_and_relevant_hits_deterministically() {
        let tags_a = vec!["git".to_string(), "vcs".to_string()];
        let tags_b = vec!["web".to_string()];
        let docs = vec![
            SearchCandidate {
                id: "fetch__fetch_url",
                name: "fetch_url",
                description: "Download a web page as markdown",
                tags: &tags_b,
            },
            SearchCandidate {
                id: "git__git_diff",
                name: "git_diff",
                description: "Inspect repository git diff",
                tags: &tags_a,
            },
        ];

        let hits = rank_documents("git diff", &docs, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "git__git_diff");

        let noise_docs = vec![SearchCandidate {
            id: "gflow__gflow_character_create",
            name: "gflow_character_create",
            description: "Nothing is generated: spends no credits.",
            tags: &[],
        }];
        let noise_hits = rank_documents("zzzzqqqq nothing matches", &noise_docs, 10);
        assert!(noise_hits.is_empty(), "Expected 0 hits for nonsense query, got {noise_hits:?}");

        let tool_noise = rank_documents("zzzz-no-such-tool", &docs, 10);
        assert!(tool_noise.is_empty(), "Expected 0 hits for zzzz-no-such-tool, got {tool_noise:?}");
    }
}
