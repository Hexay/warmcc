//! A small record of what warmcc did, and the `--stats` summary of it.

use crate::cache::Cache;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_BYTES: u64 = 4 << 20;

/// One line: `<what>\t<milliseconds>\t<why>\t<source>`. Also goes to `$WARMCC_LOG` if set.
pub fn record(cache: Option<&Cache>, what: &str, why: &str, source: &Path, took: Duration) {
    let line = format!("{what}\t{}\t{why}\t{}\n", took.as_millis(), source.display());
    let own = cache.map(|c| c.root.join("history"));
    if let Some(own) = own.as_ref().filter(|p| fs::metadata(p).is_ok_and(|m| m.len() > MAX_BYTES)) {
        let _ = fs::rename(own, own.with_extension("old"));
    }
    for path in own.into_iter().chain(std::env::var_os("WARMCC_LOG").map(PathBuf::from)) {
        if let Ok(mut f) = File::options().create(true).append(true).open(path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

pub fn summary(cache: &Cache) -> String {
    let read = |name: &str| fs::read_to_string(cache.root.join(name)).unwrap_or_default();
    let (entries, bytes) = cache.usage();
    let head = format!("Cache: {}\n  {entries} files warm, {:.1} GB\n", cache.root.display(), bytes as f64 / 1e9);
    head + &summarise(&(read("history.old") + &read("history")))
}

fn summarise(history: &str) -> String {
    let (mut warm, mut warm_ms, mut plain, mut plain_ms) = (0u64, 0u64, 0u64, 0u64);
    let (mut learned, mut learned_ms, mut saved_ms) = (0u64, 0u64, 0i64);
    let mut last_plain: HashMap<&str, u64> = HashMap::new();
    let mut reasons: HashMap<&str, u64> = HashMap::new();
    let mut blocked_by: HashMap<&str, &str> = HashMap::new();
    for line in history.lines() {
        let fields: Vec<_> = line.splitn(4, '\t').collect();
        let [what, ms, why, source] = fields[..] else { continue };
        let ms = ms.parse().unwrap_or(0);
        match what {
            "warm" => {
                (warm, warm_ms) = (warm + 1, warm_ms + ms);
                saved_ms += last_plain.get(source).map_or(0, |p| p.cast_signed() - ms.cast_signed());
            }
            "plain" => {
                (plain, plain_ms) = (plain + 1, plain_ms + ms);
                last_plain.insert(source, ms);
                *reasons.entry(explain(why)).or_default() += 1;
            }
            "discarded" => saved_ms -= ms.cast_signed(),
            "build" => {
                (learned, learned_ms) = (learned + 1, learned_ms + ms);
                let culprit = why.strip_prefix("refused at ").or(why.strip_prefix("partial, up to "));
                match culprit {
                    Some(line) => drop(blocked_by.insert(source, line)),
                    None if why == "done" => drop(blocked_by.remove(source)),
                    None => {}
                }
            }
            "skipped" => *reasons.entry(explain(why)).or_default() += 1,
            _ => {}
        }
    }
    let average = |ms: u64, n: u64| ms as f64 / 1000.0 / n.max(1) as f64;
    let mut out = format!(
        "Compiles\n  {warm:>6} warm, {:.2} s on average\n  {plain:>6} normal, {:.2} s on average\n  {learned:>6} learned in the background, {:.2} s on average\n  about {} {}\n",
        average(warm_ms, warm),
        average(plain_ms, plain),
        average(learned_ms, learned),
        minutes(saved_ms.unsigned_abs() / 1000),
        if saved_ms <= -1000 { "lost" } else { "saved" },
    );
    out += &ranked("Why compiles were not warm", reasons);
    let mut lines: HashMap<&str, u64> = HashMap::new();
    blocked_by.into_values().for_each(|line| *lines.entry(line).or_default() += 1);
    out + &ranked("Files held back by a header (see docs/clang-init-order.md)", lines)
}

fn ranked(title: &str, counts: HashMap<&str, u64>) -> String {
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|&(what, n)| (std::cmp::Reverse(n), what));
    let title = if counts.is_empty() { String::new() } else { format!("{title}\n") };
    title + &counts.iter().map(|(what, n)| format!("  {n:>6} {what}\n")).collect::<String>()
}

fn minutes(seconds: u64) -> String {
    if seconds < 60 { format!("{seconds} s") } else { format!("{} min {} s", seconds / 60, seconds % 60) }
}

fn explain(why: &str) -> &str {
    match why {
        "cold" => "first compile, or a header changed",
        "cold, warming" => "file just edited, headers being learned",
        "headers refused" => "headers not safe to reuse",
        "warm compile failed" => "compile errors, or a failed warm compile",
        "no usable preamble" => "no #include block at the top of the file",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::summarise;

    #[test]
    fn names_the_header_that_holds_files_back_until_it_is_fixed() {
        let bad = "build\t1\trefused at #include \"b.h\"\ta.cc\n";
        assert!(summarise(bad).contains("1 #include \"b.h\""));
        assert!(!summarise(&format!("{bad}build\t1\tdone\ta.cc\n")).contains("b.h"));
    }

    #[test]
    fn counts_time_saved_against_the_last_normal_compile() {
        let text =
            summarise("plain\t9000\tcold\ta.cc\nplain\t4000\tcold\ta.cc\nwarm\t1000\t\ta.cc\nwarm\t500\t\tb.cc\nbad\n");
        assert!(text.contains("2 warm, 0.75 s"), "{text}");
        assert!(text.contains("2 normal, 6.50 s"), "{text}");
        assert!(text.contains("about 3 s saved"), "{text}");
        assert!(text.contains("2 first compile"), "{text}");
        let text = summarise(
            "plain\t1000\tcold\ta.cc\nwarm\t2000\t\ta.cc\ndiscarded\t1500\tw\ta.cc\nbuild\t3000\tdone\ta.cc\n",
        );
        assert!(text.contains("about 2 s lost"), "{text}");
        assert!(text.contains("1 learned in the background, 3.00 s"), "{text}");
    }
}
