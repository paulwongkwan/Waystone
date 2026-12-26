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

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0xF900..=0xFAFF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

fn light_stem(tok: &str) -> String {
    if tok.len() <= 4 || !tok.is_ascii() {
        return tok.to_string();
    }
    if let Some(stem) = tok.strip_suffix("ies") {
        if stem.len() >= 2 {
            return format!("{stem}y");
        }
    }
    for suf in ["ing", "ed", "es", "s"] {
        if let Some(stem) = tok.strip_suffix(suf) {
            if stem.len() >= 3 {
                return stem.to_string();
            }
        }
    }
    tok.to_string()
}

/// Tokenizes identifiers (`camelCase`, `PascalCase`, `snake_case`, `kebab-case`) and Unicode/CJK text.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_ascii_buf = |buf: &mut String, out: &mut Vec<String>| {
        if !buf.is_empty() {
            out.push(buf.to_lowercase());
            buf.clear();
        }
    };

    let flush_cjk = |run: &mut Vec<char>, out: &mut Vec<String>| {
        if run.is_empty() {
            return;
        }
        for ch in run.iter() {
            out.push(ch.to_string());
        }
        for w in run.windows(2) {
            out.push(format!("{}{}", w[0], w[1]));
        }
        run.clear();
    };

    let mut prev_lower_or_digit = false;
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if is_cjk(c) {
            flush_ascii_buf(&mut buf, &mut out);
            prev_lower_or_digit = false;
            cjk_run.push(c);
            continue;
        }
        flush_cjk(&mut cjk_run, &mut out);

        if c.is_alphanumeric() {
            let next_is_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let split_camel = c.is_uppercase()
                && !buf.is_empty()
                && (prev_lower_or_digit || next_is_lower);
            if split_camel {
                flush_ascii_buf(&mut buf, &mut out);
            }
            buf.push(c);
            prev_lower_or_digit = c.is_lowercase() || c.is_ascii_digit();
        } else {
            flush_ascii_buf(&mut buf, &mut out);
            prev_lower_or_digit = false;
        }
    }
    flush_cjk(&mut cjk_run, &mut out);
    flush_ascii_buf(&mut buf, &mut out);
    out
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

struct IndexedDoc {
    id: String,
    name_lower: String,
    id_lower: String,
    desc_lower: String,
    name_trigrams: HashSet<String>,
    tf_weighted: HashMap<String, f64>,
    weighted_len: f64,
}

/// Reusable BM25F inverted index cacheable per catalog revision.
pub struct SearchIndex {
    docs: Vec<IndexedDoc>,
    df: HashMap<String, usize>,
    avg_dl: f64,
}

impl SearchIndex {
    pub fn build(docs: &[SearchCandidate<'_>]) -> Self {
        let mut df: HashMap<String, usize> = HashMap::new();
        let mut indexed = Vec::with_capacity(docs.len());
        let mut total_len = 0.0f64;

        for d in docs {
            let mut tf_weighted: HashMap<String, f64> = HashMap::new();
            let mut uniq: HashSet<String> = HashSet::new();

            let mut add_field = |raw: &str, weight: f64| {
                for tok in tokenize(raw) {
                    let stem = light_stem(&tok);
                    *tf_weighted.entry(tok.clone()).or_insert(0.0) += weight;
                    uniq.insert(tok.clone());
                    if stem != tok {
                        *tf_weighted.entry(stem.clone()).or_insert(0.0) += weight * 0.6;
                        uniq.insert(stem);
                    }
                }
            };

            add_field(d.name, 3.0);
            for t in d.tags {
                add_field(t, 2.0);
            }
            add_field(d.description, 1.0);

            let weighted_len = tf_weighted.values().sum::<f64>().max(1.0);
            total_len += weighted_len;

            for u in uniq {
                *df.entry(u).or_insert(0) += 1;
            }

            let name_lower = d.name.to_lowercase();
            indexed.push(IndexedDoc {
                id: d.id.to_string(),
                name_trigrams: trigrams(&name_lower),
                name_lower,
                id_lower: d.id.to_lowercase(),
                desc_lower: d.description.to_lowercase(),
                tf_weighted,
                weighted_len,
            });
        }

        let avg_dl = (total_len / (docs.len().max(1) as f64)).max(1.0);
        Self {
            docs: indexed,
            df,
            avg_dl,
        }
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            let mut all: Vec<SearchHit> = self
                .docs
                .iter()
                .map(|d| SearchHit {
                    id: d.id.clone(),
                    score: 1.0,
                })
                .collect();
            all.sort_by(|a, b| a.id.cmp(&b.id));
            all.truncate(limit);
            return all;
        }

        let q_lower = trimmed.to_lowercase();
        let q_tokens = tokenize(trimmed);
        if q_tokens.is_empty() {
            // Punctuation-only queries like "__" or "/" must not match every tool/skill ID.
            return Vec::new();
        }
        let meaningful_tokens: Vec<&String> = {
            let non_stop: Vec<&String> = q_tokens.iter().filter(|t| !is_stop_word(t)).collect();
            if non_stop.is_empty() {
                q_tokens.iter().collect()
            } else {
                non_stop
            }
        };
        let q_trigrams = trigrams(&q_lower);
        let n_docs = self.docs.len().max(1) as f64;
        let k1 = 1.2;
        let b = 0.75;

        let mut hits = Vec::new();
        for d in &self.docs {
            let mut score = 0.0;
            let mut matched_meaningful = 0usize;

            for qt in &q_tokens {
                let stem = light_stem(qt);
                let tf = d
                    .tf_weighted
                    .get(qt.as_str())
                    .copied()
                    .unwrap_or_else(|| d.tf_weighted.get(stem.as_str()).copied().unwrap_or(0.0));
                if tf > 0.0 {
                    let doc_freq = self
                        .df
                        .get(qt.as_str())
                        .or_else(|| self.df.get(stem.as_str()))
                        .copied()
                        .unwrap_or(1) as f64;
                    let idf = ((n_docs - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
                    let bm25 = idf
                        * ((tf * (k1 + 1.0))
                            / (tf + k1 * (1.0 - b + b * (d.weighted_len / self.avg_dl))));
                    score += bm25;
                    if meaningful_tokens.iter().any(|m| m.as_str() == qt.as_str()) {
                        matched_meaningful += 1;
                    }
                }
            }

            if d.name_lower == q_lower || d.id_lower == q_lower {
                score += 10.0;
                matched_meaningful += 1;
            } else if d.name_lower.starts_with(&q_lower) || d.id_lower.contains(&q_lower) {
                score += 4.5;
                matched_meaningful += 1;
            } else if d.desc_lower.contains(&q_lower) && !meaningful_tokens.is_empty() {
                score += 2.0;
                matched_meaningful += 1;
            } else {
                for mt in &meaningful_tokens {
                    if d.name_lower.contains(mt.as_str()) || d.id_lower.contains(mt.as_str()) {
                        matched_meaningful += 1;
                        score += 0.75;
                    }
                }
            }

            let sim = jaccard(&q_trigrams, &d.name_trigrams);
            if sim > 0.15 {
                score += sim * 2.5;
            }

            let has_strong_match = matched_meaningful > 0 || (sim > 0.25 && score >= 0.5);
            if has_strong_match && score > 0.0 {
                hits.push(SearchHit {
                    id: d.id.clone(),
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
}

/// Pure-Rust hybrid BM25F + exact/prefix boost + trigram similarity ranker.
/// Ties are broken deterministically on `id ASC`.
pub fn rank_documents(
    query: &str,
    docs: &[SearchCandidate<'_>],
    limit: usize,
) -> Vec<SearchHit> {
    SearchIndex::build(docs).search(query, limit)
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
        assert!(
            noise_hits.is_empty(),
            "Expected 0 hits for nonsense query, got {noise_hits:?}"
        );

        let tool_noise = rank_documents("zzzz-no-such-tool", &docs, 10);
        assert!(
            tool_noise.is_empty(),
            "Expected 0 hits for zzzz-no-such-tool, got {tool_noise:?}"
        );
    }

    #[test]
    fn splits_camelcase_and_matches_cjk_and_phrases() {
        let docs = vec![
            SearchCandidate {
                id: "gmail__listUnreadMessages",
                name: "listUnreadMessages",
                description: "List unread messages in inbox",
                tags: &[],
            },
            SearchCandidate {
                id: "zh__notes",
                name: "筆記助手",
                description: "搜尋香港繁體筆記",
                tags: &[],
            },
        ];
        let camel_hits = rank_documents("unread messages", &docs, 5);
        assert_eq!(camel_hits.first().map(|h| h.id.as_str()), Some("gmail__listUnreadMessages"));

        let cjk_hits = rank_documents("筆記", &docs, 5);
        assert_eq!(cjk_hits.first().map(|h| h.id.as_str()), Some("zh__notes"));
    }

    #[test]
    fn punctuation_only_queries_return_no_hits() {
        let docs = vec![
            SearchCandidate {
                id: "git__git_diff",
                name: "git_diff",
                description: "Inspect repository git diff",
                tags: &[],
            },
            SearchCandidate {
                id: "owner/my-skill",
                name: "my-skill",
                description: "A skill with slash in id",
                tags: &[],
            },
        ];
        for q in ["__", "/", "---", "...", "!!!", "::"] {
            let hits = rank_documents(q, &docs, 10);
            assert!(
                hits.is_empty(),
                "Expected 0 hits for punctuation-only query {q:?}, got {hits:?}"
            );
        }
    }
}
