//! Empty-chat display copy. No prompt, draft, gateway or conversation data here.
use crate::i18n::Language;
use chrono::{Datelike, Local, Timelike};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path, sync::LazyLock};
use unicode_segmentation::UnicodeSegmentation;

const SOURCE: &str = include_str!("../../assets/reading-greetings.tsv");
const RECENT: usize = 256;
const HISTORY: &str = "reading-greetings.json";
const CUSTOM_BASE: u16 = 600;
const CUSTOM_LIMIT: usize = 32;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GreetingMode {
    #[default]
    Rotating,
    Fixed,
    Custom,
}

struct Line {
    tag: &'static str,
    text: [&'static str; 3],
}

static LINES: LazyLock<Vec<Line>> = LazyLock::new(|| {
    SOURCE
        .lines()
        .filter_map(|row| {
            let mut cells = row.split('\t');
            Some(Line {
                tag: cells.next()?,
                text: [cells.next()?, cells.next()?, cells.next()?],
            })
        })
        .collect()
});

struct Context {
    hour: u32,
    weekend: bool,
    returning: bool,
    rare: bool,
}

impl Context {
    fn allows(&self, tag: &str) -> bool {
        match tag {
            "morning" => (5..12).contains(&self.hour),
            "afternoon" => (12..17).contains(&self.hour),
            "evening" => (17..22).contains(&self.hour),
            "night" => self.hour >= 22 || self.hour < 5,
            "weekend" => self.weekend,
            "return" => self.returning,
            "rare" => self.rare,
            "curious" | "quiet" | "make" | "focus" => true,
            _ => false,
        }
    }
}

pub(super) fn bounded_pool(value: &str) -> String {
    value
        .split('|')
        .take(CUSTOM_LIMIT)
        .map(|item| {
            let mut text = String::new();
            for cluster in item.graphemes(true).take(96) {
                if text.len() + cluster.len() > 384 {
                    break;
                }
                if !cluster.contains(char::is_control)
                    && !cluster.contains(['\u{2028}', '\u{2029}'])
                {
                    text.push_str(cluster);
                }
            }
            text
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn usable(text: &str, name: &str) -> bool {
    !text.is_empty() && (!name.is_empty() || !text.contains("{name}"))
}

fn builtins(context: &Context, language: Language, name: &str) -> Vec<(u16, &'static str)> {
    let column = match language {
        Language::English => 0,
        Language::Simplified => 1,
        Language::Traditional => 2,
    };
    LINES
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let text = line.text[column];
            (context.allows(line.tag) && usable(text, name)).then_some((i as u16, text))
        })
        .collect()
}

fn custom<'a>(pool: &'a str, name: &str) -> Vec<(u16, &'a str)> {
    let mut seen = std::collections::HashSet::new();
    pool.split('|')
        .take(CUSTOM_LIMIT)
        .enumerate()
        .filter_map(|(i, item)| {
            let text = item.trim();
            if !usable(text, name)
                || text.matches("{name}").count() > 1
                || !seen.insert(text.replace("{name}", name))
            {
                return None;
            }
            Some((CUSTOM_BASE + i as u16, text))
        })
        .collect()
}

// Oldest first. Never store names, custom text, times or session IDs in the history.
fn load(root: &Path) -> Vec<u16> {
    let Ok(file) = std::fs::File::open(root.join(HISTORY)) else {
        return Vec::new();
    };
    let mut ids: Vec<u16> = serde_json::from_reader(file.take(4096)).unwrap_or_default();
    ids.drain(..ids.len().saturating_sub(RECENT));
    ids
}

fn remember(root: &Path, ids: &[u16]) {
    if let Ok(temp) = tempfile::NamedTempFile::new_in(root)
        && serde_json::to_writer(temp.as_file(), ids).is_ok()
    {
        let _ = temp.persist(root.join(HISTORY));
    }
}

// Prefer an unseen line, or the least recently used one for small custom pools.
fn draw<'a>(
    mut options: Vec<(u16, &'a str)>,
    recent: &[u16],
    seed: usize,
) -> Option<(u16, &'a str)> {
    let mut rank = [0usize; CUSTOM_BASE as usize + CUSTOM_LIMIT];
    for (i, &id) in recent.iter().enumerate() {
        if let Some(slot) = rank.get_mut(id as usize) {
            *slot = i + 1;
        }
    }
    let best = options.iter().map(|(id, _)| rank[*id as usize]).min()?;
    options.retain(|(id, _)| rank[*id as usize] == best);
    Some(options[seed % options.len()])
}

#[derive(Default)]
pub(super) struct Rotation {
    pub title: Option<String>,
    recent: Option<Vec<u16>>,
}

impl Rotation {
    pub fn select(
        &mut self,
        root: &Path,
        language: Language,
        name: &str,
        pool: Option<&str>,
        returning: bool,
    ) {
        let recent = self.recent.get_or_insert_with(|| load(root));
        let seed = uuid::Uuid::new_v4().as_u128() as usize;
        let options = match pool {
            Some(pool) => custom(pool, name),
            None => {
                let now = Local::now();
                let context = Context {
                    hour: now.hour(),
                    weekend: now.weekday().number_from_monday() >= 6,
                    returning,
                    rare: seed & 7 == 0,
                };
                builtins(&context, language, name)
            }
        };
        if let Some((id, text)) = draw(options, recent, seed >> 3) {
            self.title = Some(text.replace("{name}", name));
            recent.retain(|&old| old != id);
            recent.push(id);
            recent.drain(..recent.len().saturating_sub(RECENT));
            remember(root, recent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn reading_catalog_has_six_hundred_distinct_localized_lines() {
        assert_eq!(SOURCE.lines().count(), 600);
        assert_eq!(LINES.len(), 600);
        assert_eq!(
            SOURCE
                .lines()
                .filter(|s| s.split('\t').count() == 4)
                .count(),
            600
        );
        assert_eq!(
            LINES
                .iter()
                .filter(|s| s.text[0].contains("{name}"))
                .count(),
            75
        );
        for (column, limit) in [56, 28, 28].into_iter().enumerate() {
            let mut seen = HashSet::new();
            for row in LINES.iter() {
                let title = row.text[column];
                assert_eq!(title.trim(), title);
                assert!(title.chars().count() <= limit);
                let count = title.matches("{name}").count();
                assert!(count <= 1);
                assert_eq!(count, row.text[0].matches("{name}").count());
                let plain = title.replace("{name}", "");
                assert!(!plain.contains(['{', '}']));
                let key: String = plain
                    .to_lowercase()
                    .chars()
                    .filter(|ch| ch.is_alphanumeric())
                    .collect();
                assert!(!key.is_empty() && seen.insert(key), "{title}");
            }
        }
    }

    #[test]
    fn reading_greetings_filter_the_local_clock_weekends_and_personalization() {
        let mut context = Context {
            hour: 0,
            weekend: false,
            returning: false,
            rare: false,
        };
        let mut eligible = HashSet::new();
        for hour in 0..24 {
            context.hour = hour;
            let expected = match hour {
                0..=4 | 22..=23 => "night",
                5..=11 => "morning",
                12..=16 => "afternoon",
                17..=21 => "evening",
                _ => unreachable!(),
            };
            for tag in ["morning", "afternoon", "evening", "night"] {
                assert_eq!(context.allows(tag), tag == expected);
            }
            for (id, title) in builtins(&context, Language::English, "") {
                assert!(!title.contains("{name}"));
                assert!(!matches!(
                    LINES[id as usize].tag,
                    "return" | "rare" | "weekend"
                ));
            }
            let all = Context {
                hour,
                weekend: true,
                returning: true,
                rare: true,
            };
            for (id, title) in builtins(&all, Language::Traditional, "Lin") {
                assert_eq!(title, LINES[id as usize].text[2]);
                eligible.insert(id);
            }
        }
        assert_eq!(eligible.len(), 600);
    }

    #[test]
    fn reading_history_excludes_the_last_256_across_reopen_without_saving_text() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut seen = HashSet::new();
        let mut rotation = Rotation::default();
        for n in 0..257 {
            if n == 248 {
                rotation = Rotation::default();
            }
            rotation.select(root, Language::Simplified, "Private", None, false);
            let title = rotation.title.take().unwrap();
            assert!(!title.contains("{name}"));
            assert!(seen.insert(title));
        }
        let stored: Vec<u16> =
            serde_json::from_slice(&std::fs::read(root.join(HISTORY)).unwrap()).unwrap();
        assert_eq!(stored.len(), 256);
        assert!(stored.iter().all(|id| *id < 600));
    }

    #[test]
    fn reading_custom_pool_handles_deduplication_limits_and_invalid_history() {
        assert_eq!(custom(" | Hi {name} | Hi Lin | Next | ", "Lin").len(), 2);
        assert_eq!(bounded_pool("\r\nHello\u{2028}\0|World"), "Hello|World");
        assert_eq!(bounded_pool(&"竹".repeat(100)), "竹".repeat(96));
        assert_eq!(bounded_pool(&"x|".repeat(100)).split('|').count(), 32);
        assert_eq!(
            draw(custom("A|B|C", ""), &[601, 600, 602], 9).unwrap().1,
            "B"
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(HISTORY), b"not json").unwrap();
        let mut rotation = Rotation::default();
        rotation.select(
            dir.path(),
            Language::English,
            "",
            Some("Hi {name}|Ready"),
            false,
        );
        assert_eq!(rotation.title.as_deref(), Some("Ready"));
        assert_eq!(load(dir.path()), vec![601]);
        assert_eq!(
            draw(custom("only", ""), &[65535, 600], 0).unwrap().1,
            "only"
        );
    }
}
