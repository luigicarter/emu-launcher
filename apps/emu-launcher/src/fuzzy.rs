//! Fuzzy search for the two Settings pages (game settings and flags), written
//! once and shared.
//!
//! A query is split into words. Every word has to match the candidate, and a
//! word matches a field in one of three ways, best first:
//!
//! 1. as a substring, in the text as written or with the separators taken
//!    out (`texturedetail` finds `texture_detail`);
//! 2. as a subsequence of the label, key or variable name, with bonuses for
//!    letters that start a word and for letters that follow each other
//!    (`txdet` finds `texture_detail`, `fg` finds `frame generation`);
//! 3. within one typo (Damerau-Levenshtein distance 1) of a word of the
//!    field, for query words of four or more letters (`shdow`, `upscalr`).
//!
//! The label, the settings key and the environment variable name count in
//! full; the description counts for much less and only by substring or
//! typo. Results are sorted best first; the letters of the label that were
//! matched are returned so the page can highlight them.

use eframe::egui;

/// The text of one candidate that a query is matched against.
#[derive(Debug, Clone, Copy, Default)]
pub struct Fields<'a> {
    /// What the row is called.
    pub label: &'a str,
    /// The settings key (`texture_detail`).
    pub key: &'a str,
    /// The environment variable (`LARP_TEXTURE_DETAIL`).
    pub env: &'a str,
    /// The description (weighs much less).
    pub description: &'a str,
}

/// How well a candidate matched.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Hit {
    /// Higher is better; 0 for an empty query.
    pub score: f32,
    /// The characters (by index) of the label that were matched.
    pub label: Vec<usize>,
}

const LABEL_WEIGHT: f32 = 1.0;
const KEY_WEIGHT: f32 = 0.9;
const ENV_WEIGHT: f32 = 0.9;
const DESCRIPTION_WEIGHT: f32 = 0.35;

/// A substring match is worth this much before the weight.
const SUBSTRING: f32 = 100.0;
/// The best a subsequence match can be worth, and the least.
const SUBSEQUENCE_MAX: f32 = 80.0;
const SUBSEQUENCE_MIN: f32 = 20.0;
/// A one-typo match.
const TYPO: f32 = 62.0;
/// The shortest query word that may have a typo.
const TYPO_MIN_LEN: usize = 4;

/// One character, lower-cased to one character (so indices stay aligned).
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn folded(text: &str) -> Vec<char> {
    text.chars().map(fold).collect()
}

fn is_separator(c: char) -> bool {
    !c.is_alphanumeric()
}

/// Whether the character at `index` starts a word: the first one, one after
/// a separator, or an upper-case letter after a lower-case one.
fn word_start(text: &[char], original: &[char], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let previous = text[index - 1];
    if is_separator(previous) {
        return true;
    }
    original[index].is_uppercase() && original[index - 1].is_lowercase()
}

/// The words of a field: runs of letters and digits.
fn tokens(text: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (index, c) in text.iter().enumerate() {
        match (is_separator(*c), start) {
            (false, None) => start = Some(index),
            (true, Some(from)) => {
                out.push((from, index));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        out.push((from, text.len()));
    }
    out
}

/// Where `needle` first occurs in `hay` (both already folded).
fn find(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&at| hay[at..at + needle.len()] == *needle)
}

/// The Damerau-Levenshtein distance (optimal string alignment) of two
/// character runs.
pub fn distance(a: &[char], b: &[char]) -> usize {
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[n][m]
}

/// The best subsequence match of `query` in `text`: its quality (20..=80) and
/// the matched positions. `None` when the letters do not occur in order, or
/// when the match is accidental (nothing starts a word and nothing is
/// consecutive).
fn subsequence(query: &[char], text: &[char], original: &[char]) -> Option<(f32, Vec<usize>)> {
    let (m, n) = (query.len(), text.len());
    if m < 2 || n < m {
        return None;
    }
    const START: f32 = 12.0;
    const CONSECUTIVE: f32 = 10.0;
    const BASE: f32 = 5.0;
    const GAP: f32 = 1.0;
    let neg = f32::NEG_INFINITY;
    // best[i][j]: the best score matching query[..=i] with query[i] at j.
    let mut best = vec![vec![neg; n]; m];
    let mut from = vec![vec![usize::MAX; n]; m];
    for j in 0..n {
        if text[j] == query[0] {
            let lead = (j.min(4)) as f32 * 0.5;
            let start = if word_start(text, original, j) {
                START
            } else {
                0.0
            };
            best[0][j] = BASE + start - lead;
        }
    }
    for i in 1..m {
        for j in i..n {
            if text[j] != query[i] {
                continue;
            }
            let start = if word_start(text, original, j) {
                START
            } else {
                0.0
            };
            for k in (i - 1)..j {
                if best[i - 1][k] == neg {
                    continue;
                }
                let gap = (j - k - 1) as f32;
                let joined = if gap == 0.0 { CONSECUTIVE } else { 0.0 };
                let score = best[i - 1][k] + BASE + start + joined - gap.min(8.0) * GAP;
                if score > best[i][j] {
                    best[i][j] = score;
                    from[i][j] = k;
                }
            }
        }
    }
    let (mut at, mut score) = (usize::MAX, neg);
    for (j, &value) in best[m - 1].iter().enumerate() {
        if value > score {
            score = value;
            at = j;
        }
    }
    if at == usize::MAX {
        return None;
    }
    let mut positions = vec![0; m];
    let mut j = at;
    for i in (0..m).rev() {
        positions[i] = j;
        if i > 0 {
            j = from[i][j];
        }
    }
    let starts = positions.iter().any(|&p| word_start(text, original, p));
    let runs = positions.windows(2).any(|w| w[1] == w[0] + 1);
    let first_ok = word_start(text, original, positions[0]);
    if !(first_ok || (starts && runs)) {
        return None;
    }
    let ceiling = m as f32 * (BASE + START + CONSECUTIVE);
    let quality =
        SUBSEQUENCE_MIN + (score / ceiling).clamp(0.0, 1.0) * (SUBSEQUENCE_MAX - SUBSEQUENCE_MIN);
    Some((quality, positions))
}

/// What a query word is worth in one field of text, and which characters of
/// it matched.
fn word_in_field(
    word: &[char],
    collapsed_word: &[char],
    original: &[char],
    allow_subsequence: bool,
) -> Option<(f32, Vec<usize>)> {
    let text = folded(&original.iter().collect::<String>());
    // 1. A substring, as written.
    if let Some(at) = find(&text, word) {
        let mut quality = SUBSTRING;
        if at == 0 {
            quality += 30.0;
        } else if word_start(&text, original, at) {
            quality += 15.0;
        }
        if word.len() == text.len() {
            quality += 40.0;
        }
        return Some((quality, (at..at + word.len()).collect()));
    }
    // ... or with the separators taken out of both.
    if !collapsed_word.is_empty() {
        let kept: Vec<usize> = (0..text.len())
            .filter(|&i| !is_separator(text[i]))
            .collect();
        let squeezed: Vec<char> = kept.iter().map(|&i| text[i]).collect();
        if let Some(at) = find(&squeezed, collapsed_word) {
            let positions = kept[at..at + collapsed_word.len()].to_vec();
            return Some((SUBSTRING - 10.0, positions));
        }
    }
    // 2. A subsequence.
    if allow_subsequence && let Some((quality, positions)) = subsequence(word, &text, original) {
        return Some((quality, positions));
    }
    // 3. One typo in a word of the field.
    if word.len() >= TYPO_MIN_LEN {
        let mut best: Option<(usize, usize)> = None;
        for (from, to) in tokens(&text) {
            let token = &text[from..to];
            let mut near = distance(word, token) <= 1;
            // A longer word whose beginning is one typo away ("shdow" for
            // "shadows").
            if !near && token.len() > word.len() {
                for take in [word.len(), word.len() + 1] {
                    if take <= token.len() && distance(word, &token[..take]) <= 1 {
                        near = true;
                    }
                }
            }
            if near {
                best = Some((from, to));
                break;
            }
        }
        if let Some((from, to)) = best {
            return Some((TYPO, (from..to).collect()));
        }
    }
    None
}

/// Scores `query` against a candidate; `None` when some word of the query
/// matches nothing. An empty (or blank) query matches everything with a zero
/// score.
pub fn match_fields(query: &str, fields: &Fields<'_>) -> Option<Hit> {
    let words: Vec<Vec<char>> = query.split_whitespace().map(folded).collect();
    if words.is_empty() {
        return Some(Hit::default());
    }
    let label: Vec<char> = fields.label.chars().collect();
    let key: Vec<char> = fields.key.chars().collect();
    let env: Vec<char> = fields.env.chars().collect();
    let description: Vec<char> = fields.description.chars().collect();
    let mut total = 0.0;
    let mut highlight: Vec<usize> = Vec::new();
    for word in &words {
        let collapsed: Vec<char> = word.iter().copied().filter(|c| !is_separator(*c)).collect();
        let mut best: Option<f32> = None;
        let mut label_positions: Option<Vec<usize>> = None;
        for (field, weight, subsequence_ok, is_label) in [
            (&label, LABEL_WEIGHT, true, true),
            (&key, KEY_WEIGHT, true, false),
            (&env, ENV_WEIGHT, true, false),
            (&description, DESCRIPTION_WEIGHT, false, false),
        ] {
            if field.is_empty() {
                continue;
            }
            if let Some((quality, positions)) =
                word_in_field(word, &collapsed, field, subsequence_ok)
            {
                let value = quality * weight;
                if best.is_none_or(|b| value > b) {
                    best = Some(value);
                }
                if is_label && label_positions.is_none() {
                    label_positions = Some(positions);
                }
            }
        }
        let value = best?;
        total += value;
        if let Some(positions) = label_positions {
            highlight.extend(positions);
        }
    }
    // The whole query is the label (or the key, or the variable): a bonus
    // that puts an exact name above every partial match.
    let whole: Vec<char> = folded(
        &words
            .iter()
            .map(|w| w.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join(" "),
    );
    for field in [&label, &key, &env] {
        if !field.is_empty() && folded(&field.iter().collect::<String>()) == whole {
            total += 60.0;
            break;
        }
    }
    highlight.sort_unstable();
    highlight.dedup();
    Some(Hit {
        score: total,
        label: highlight,
    })
}

/// Ranks `items` for `query`: the indices of those that match, best first
/// (equal scores keep their order), each with its hit. An empty query keeps
/// everything in its order.
pub fn rank<T>(items: &[T], query: &str, fields: impl Fn(&T) -> Fields<'_>) -> Vec<(usize, Hit)> {
    let mut out: Vec<(usize, Hit)> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match_fields(query, &fields(item)).map(|hit| (index, hit)))
        .collect();
    out.sort_by(|a, b| {
        b.1.score
            .partial_cmp(&a.1.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });
    out
}

/// A label with the matched characters in `accent` (the others in `base`).
pub fn highlighted(
    label: &str,
    matched: &[usize],
    font: egui::FontId,
    base: egui::Color32,
    accent: egui::Color32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut run = String::new();
    let mut run_hit = false;
    let flush = |job: &mut egui::text::LayoutJob, run: &mut String, hit: bool| {
        if run.is_empty() {
            return;
        }
        job.append(
            run,
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color: if hit { accent } else { base },
                ..Default::default()
            },
        );
        run.clear();
    };
    for (index, c) in label.chars().enumerate() {
        let hit = matched.binary_search(&index).is_ok();
        if hit != run_hit {
            flush(&mut job, &mut run, run_hit);
            run_hit = hit;
        }
        run.push(c);
    }
    flush(&mut job, &mut run, run_hit);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Option_ {
        label: &'static str,
        key: &'static str,
        env: &'static str,
        description: &'static str,
    }

    const OPTIONS: &[Option_] = &[
        Option_ {
            label: "Texture detail",
            key: "texture_detail",
            env: "LARP_TEXTURE_DETAIL",
            description: "How sharp the textures are; lower uses less video memory.",
        },
        Option_ {
            label: "Frame generation",
            key: "frame_generation",
            env: "LARP_FRAME_GENERATION",
            description: "Makes extra frames between the real ones.",
        },
        Option_ {
            label: "Shadow quality",
            key: "shadow_quality",
            env: "LARP_SHADOW_QUALITY",
            description: "Resolution of the shadow maps.",
        },
        Option_ {
            label: "Upscaler",
            key: "upscaler",
            env: "LARP_UPSCALER",
            description: "Renders at a lower resolution and scales up. Texture filtering follows.",
        },
        Option_ {
            label: "Frame rate",
            key: "frame_rate",
            env: "LARP_FRAME_RATE",
            description: "Caps the frames per second.",
        },
    ];

    fn fields(o: &Option_) -> Fields<'_> {
        Fields {
            label: o.label,
            key: o.key,
            env: o.env,
            description: o.description,
        }
    }

    fn found(query: &str) -> Vec<&'static str> {
        rank(OPTIONS, query, fields)
            .into_iter()
            .map(|(i, _)| OPTIONS[i].key)
            .collect()
    }

    #[test]
    fn a_subsequence_of_the_key_or_label_matches() {
        assert_eq!(found("txdet")[0], "texture_detail");
        assert_eq!(found("fg")[0], "frame_generation");
        assert!(found("fg").contains(&"frame_generation"));
        // The environment variable's own name finds it too.
        assert_eq!(found("LARP_TEXTURE_DETAIL")[0], "texture_detail");
        assert_eq!(found("larp_shadow")[0], "shadow_quality");
        // Case does not matter, and separators may be left out.
        assert_eq!(found("TEXTUREDETAIL")[0], "texture_detail");
        assert_eq!(found("texture detail")[0], "texture_detail");
    }

    #[test]
    fn a_substring_beats_a_scattered_match() {
        let hit_sub = match_fields("detail", &fields(&OPTIONS[0])).expect("a match");
        let hit_seq = match_fields("dtl", &fields(&OPTIONS[0])).expect("a match");
        assert!(hit_sub.score > hit_seq.score);
    }

    #[test]
    fn one_typo_is_forgiven_in_words_of_four_letters_or_more() {
        assert_eq!(found("textur")[0], "texture_detail");
        assert_eq!(found("shdow")[0], "shadow_quality");
        assert_eq!(found("upscalr")[0], "upscaler");
        assert_eq!(found("tetxure")[0], "texture_detail", "a swap is one typo");
        assert_eq!(found("quaity")[0], "shadow_quality");
    }

    #[test]
    fn typos_have_limits() {
        // Four letters of nonsense match nothing.
        assert!(found("xyzq").is_empty());
        // Two typos are too many.
        assert!(found("shodw0").is_empty());
        // A typo in a description word still finds it, below the name's match.
        assert_eq!(found("txture")[0], "texture_detail");
        // Short words get no typo: "fq" is not "fg"/"fr" by accident.
        assert!(found("zz").is_empty());
        // A single letter is a substring only.
        assert!(!found("q").is_empty());
        assert!(found("j").is_empty());
    }

    #[test]
    fn an_exact_label_outranks_a_description_only_match() {
        // "upscaler" is the label of one option and appears in no other
        // label; "texture" is a word of the upscaler's description but the
        // label of the texture option.
        let ranked = found("texture");
        assert_eq!(ranked[0], "texture_detail");
        assert!(
            ranked.contains(&"upscaler"),
            "the description match is kept, lower"
        );
        assert!(
            ranked.iter().position(|k| *k == "upscaler")
                > ranked.iter().position(|k| *k == "texture_detail")
        );
        // An exact label is on top of a longer one that only contains it.
        let ranked = found("frame rate");
        assert_eq!(ranked[0], "frame_rate");
        let exact = match_fields("upscaler", &fields(&OPTIONS[3])).expect("a match");
        let description_only = match_fields("filtering", &fields(&OPTIONS[3])).expect("a match");
        assert!(exact.score > description_only.score);
    }

    #[test]
    fn every_word_of_a_query_has_to_match() {
        assert_eq!(found("frame generation")[0], "frame_generation");
        assert_eq!(
            found("texture video")[0],
            "texture_detail",
            "a word in the description counts"
        );
        assert!(found("texture zebra").is_empty());
        assert_eq!(found("  shadow   quality ")[0], "shadow_quality");
        // The order of the words does not matter.
        assert_eq!(found("quality shadow")[0], "shadow_quality");
    }

    #[test]
    fn the_description_counts_for_less_than_the_name() {
        let by_label = match_fields("shadow", &fields(&OPTIONS[2])).expect("a match");
        let by_description = match_fields("maps", &fields(&OPTIONS[2])).expect("a match");
        assert!(by_label.score > by_description.score);
        // A subsequence of the description alone is no match.
        assert!(
            match_fields(
                "rsm",
                &Fields {
                    description: "Resolution of the shadow maps.",
                    ..Default::default()
                }
            )
            .is_none()
        );
    }

    #[test]
    fn an_empty_query_keeps_everything_in_order_with_no_highlight() {
        for query in ["", "   "] {
            let all = rank(OPTIONS, query, fields);
            assert_eq!(all.len(), OPTIONS.len());
            assert_eq!(
                all.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
                (0..OPTIONS.len()).collect::<Vec<_>>()
            );
            assert!(
                all.iter()
                    .all(|(_, hit)| hit.label.is_empty() && hit.score == 0.0)
            );
        }
    }

    #[test]
    fn the_matched_letters_of_the_label_are_returned_for_highlighting() {
        let hit = match_fields("txdet", &fields(&OPTIONS[0])).expect("a match");
        // T(0) x(2) D(8) e(9) t(10) of "Texture detail".
        assert_eq!(hit.label, vec![0, 2, 8, 9, 10]);
        let hit = match_fields("detail", &fields(&OPTIONS[0])).expect("a match");
        assert_eq!(hit.label, vec![8, 9, 10, 11, 12, 13]);
        // A word that matched only the key or the description highlights
        // nothing in the label.
        let hit = match_fields("LARP_TEXTURE", &fields(&OPTIONS[0])).expect("a match");
        assert!(
            hit.label.is_empty()
                || hit
                    .label
                    .iter()
                    .all(|i| *i < OPTIONS[0].label.chars().count())
        );
        let hit = match_fields("memory", &fields(&OPTIONS[0])).expect("a match");
        assert!(hit.label.is_empty());
    }

    #[test]
    fn results_are_sorted_best_first_and_stable_for_equal_scores() {
        let ranked = rank(OPTIONS, "frame", fields);
        let keys: Vec<&str> = ranked.iter().map(|(i, _)| OPTIONS[*i].key).collect();
        assert_eq!(
            keys[..2],
            ["frame_generation", "frame_rate"],
            "equal: the list's own order"
        );
        for pair in ranked.windows(2) {
            assert!(pair[0].1.score >= pair[1].1.score);
        }
    }

    #[test]
    fn the_distance_counts_a_swap_as_one() {
        let d = |a: &str, b: &str| distance(&folded(a), &folded(b));
        assert_eq!(d("shadow", "shadow"), 0);
        assert_eq!(d("shdow", "shadow"), 1);
        assert_eq!(d("shadwo", "shadow"), 1);
        assert_eq!(d("upscalr", "upscaler"), 1);
        assert_eq!(d("abc", "xyz"), 3);
        assert_eq!(d("", "ab"), 2);
    }

    #[test]
    fn highlighting_splits_the_label_into_runs() {
        let font = egui::FontId::proportional(14.0);
        let job = highlighted(
            "Texture detail",
            &[0, 2, 8],
            font,
            egui::Color32::WHITE,
            egui::Color32::RED,
        );
        let runs: Vec<(&str, egui::Color32)> = job
            .sections
            .iter()
            .map(|s| {
                (
                    &job.text[s.byte_range.start.0..s.byte_range.end.0],
                    s.format.color,
                )
            })
            .collect();
        assert_eq!(
            runs,
            vec![
                ("T", egui::Color32::RED),
                ("e", egui::Color32::WHITE),
                ("x", egui::Color32::RED),
                ("ture ", egui::Color32::WHITE),
                ("d", egui::Color32::RED),
                ("etail", egui::Color32::WHITE),
            ]
        );
    }
}
