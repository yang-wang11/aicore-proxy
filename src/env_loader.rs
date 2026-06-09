//! `.env` loader with shell-overrides-dotenv precedence.
//!
//! Behavior:
//! 1. Read `./.env` (cwd only, no parent-directory walk).
//! 2. For each `KEY=VALUE` parsed: if the process env (i.e. shell) doesn't
//!    already have `KEY`, write the `.env` value into process env.
//!    Shell-set keys are left untouched — shell wins.
//! 3. If `dotenvy` aborts the file on a malformed line, fall through to a
//!    forgiving line-by-line parser so a single bad line doesn't black-hole
//!    the rest of the file.
//! 4. Auto-default `MODEL_MAPPER_RULES_PATH` to `./rules.json` when neither
//!    `.env` nor shell set it and the file exists in cwd.
//!
//! Production (Docker/K8s): no `.env` ships → step 1 is a no-op INFO; the
//! container/pod env is the only source.

use std::collections::BTreeMap;
use std::path::Path;

const DOTENV_PATH: &str = ".env";
const RULES_PATH: &str = "rules.json";
const RULES_KEY: &str = "MODEL_MAPPER_RULES_PATH";

#[derive(Debug, Default, Clone)]
pub struct EnvLoadReport {
    /// Number of keys parsed from `.env` (regardless of whether they were
    /// applied — a shell-shadowed key still counts as parsed).
    pub dotenv_keys_parsed: usize,
    /// Number of keys actually written to process env from `.env`
    /// (i.e. shell didn't already have them).
    pub dotenv_keys_applied: usize,
    /// Number of malformed lines skipped by the forgiving fallback parser.
    pub malformed_lines_skipped: usize,
    /// `.env` did not exist or was unreadable.
    pub dotenv_missing: bool,
    /// `MODEL_MAPPER_RULES_PATH` was defaulted to `./rules.json` because
    /// it was unset and `./rules.json` existed.
    pub rules_path_defaulted: bool,
}

/// Load `.env` then have shell exports override anything it set.
///
/// Logs an INFO summary at the end. Never panics; never returns an error —
/// a missing or malformed `.env` is a soft signal, not a fatal one
/// (production has no `.env`).
pub fn load_env() -> EnvLoadReport {
    let mut report = EnvLoadReport::default();

    // Read `.env` from cwd only.
    let dotenv_map = if Path::new(DOTENV_PATH).is_file() {
        read_dotenv(DOTENV_PATH, &mut report)
    } else {
        report.dotenv_missing = true;
        BTreeMap::new()
    };
    report.dotenv_keys_parsed = dotenv_map.len();

    // Apply: shell wins. For each `.env` key not already set in process env,
    // write the `.env` value. SAFETY: single-threaded startup, called from
    // `main()` before any tokio tasks spawn.
    for (k, v) in &dotenv_map {
        if std::env::var_os(k).is_none() {
            std::env::set_var(k, v);
            report.dotenv_keys_applied += 1;
        }
    }

    // Convenience default for MODEL_MAPPER_RULES_PATH.
    let rules_unset = std::env::var(RULES_KEY)
        .ok()
        .filter(|s| !s.is_empty())
        .is_none();
    if rules_unset && Path::new(RULES_PATH).is_file() {
        std::env::set_var(RULES_KEY, RULES_PATH);
        report.rules_path_defaulted = true;
    }

    log_summary(&report);
    report
}

/// Read `.env` into a map. Tries `dotenvy::from_filename_iter` first; if it
/// aborts mid-file (e.g. a single bad quote tripping the strict parser),
/// the forgiving fallback parser runs over the whole file so we don't lose
/// the keys after the malformed line.
fn read_dotenv(path: &str, report: &mut EnvLoadReport) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut dotenvy_aborted = false;

    if let Ok(iter) = dotenvy::from_filename_iter(path) {
        for entry in iter {
            match entry {
                Ok((k, v)) => {
                    out.insert(k, v);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "dotenvy parse error — falling back to forgiving parser");
                    dotenvy_aborted = true;
                    break;
                }
            }
        }
    } else {
        // Couldn't open via dotenvy; try fallback.
        dotenvy_aborted = true;
    }

    if dotenvy_aborted {
        forgiving_parse(path, &mut out, report);
    }

    out
}

/// Line-oriented `KEY=VALUE` parser that tolerates malformed lines (skips
/// them with a WARN). Used only as a fallback when dotenvy refuses the file.
///
/// Accepts:
///   - `KEY=value`              (unquoted)
///   - `KEY="value"`            (double-quoted; supports escapes \\ \" \n \t)
///   - `KEY='value'`            (single-quoted; literal — no escapes)
///   - blank lines and `# comments`
///
/// Rejects (skipped with WARN):
///   - lines without `=`
///   - keys not matching `[A-Za-z_][A-Za-z0-9_]*`
///   - quoted values without a matching closing quote on the same line
fn forgiving_parse(path: &str, out: &mut BTreeMap<String, String>, report: &mut EnvLoadReport) {
    let content = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, %path, "fallback parser cannot read .env");
            return;
        }
    };

    for (lineno_zero, raw) in content.lines().enumerate() {
        let lineno = lineno_zero + 1;
        let line = raw.trim_start();

        // skip blanks & comments
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // strip optional `export ` prefix
        let line = line.strip_prefix("export ").unwrap_or(line);

        // split on first `=`
        let Some(eq) = line.find('=') else {
            report.malformed_lines_skipped += 1;
            tracing::warn!(line = lineno, "skipping malformed line: no `=`");
            continue;
        };
        let (key, rest) = line.split_at(eq);
        let key = key.trim_end();
        let value_raw = &rest[1..]; // drop the `=`

        if !is_valid_key(key) {
            report.malformed_lines_skipped += 1;
            tracing::warn!(line = lineno, "skipping malformed line: invalid key");
            continue;
        }

        let value = match parse_value(value_raw) {
            Ok(v) => v,
            Err(reason) => {
                report.malformed_lines_skipped += 1;
                tracing::warn!(
                    line = lineno,
                    key = %key,
                    reason = %reason,
                    "skipping malformed line"
                );
                continue;
            }
        };

        // Don't clobber an entry dotenvy already produced — this fallback
        // is purely additive for lines dotenvy missed.
        out.entry(key.to_string()).or_insert(value);
    }
}

fn is_valid_key(k: &str) -> bool {
    let mut chars = k.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parse the right-hand side of `KEY=…`. Returns the unwrapped value.
fn parse_value(raw: &str) -> Result<String, &'static str> {
    let raw = raw.trim_start();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let first = raw.as_bytes()[0];
    match first {
        b'"' => {
            // Find closing unescaped `"` on the same line.
            let body = &raw[1..];
            let mut out = String::with_capacity(body.len());
            let mut chars = body.char_indices();
            while let Some((_, c)) = chars.next() {
                match c {
                    '"' => return Ok(out),
                    '\\' => match chars.next() {
                        Some((_, esc)) => match esc {
                            'n' => out.push('\n'),
                            't' => out.push('\t'),
                            'r' => out.push('\r'),
                            '\\' => out.push('\\'),
                            '"' => out.push('"'),
                            other => {
                                out.push('\\');
                                out.push(other);
                            }
                        },
                        None => return Err("trailing backslash"),
                    },
                    other => out.push(other),
                }
            }
            Err("unterminated double-quoted value")
        }
        b'\'' => {
            // Literal — no escape processing, just find the closing `'`.
            let body = &raw[1..];
            match body.find('\'') {
                Some(end) => Ok(body[..end].to_string()),
                None => Err("unterminated single-quoted value"),
            }
        }
        _ => {
            // Unquoted: take to end-of-line, but strip an inline `# comment`
            // when preceded by whitespace.
            if let Some(hash) = find_inline_comment(raw) {
                Ok(raw[..hash].trim_end().to_string())
            } else {
                Ok(raw.trim_end().to_string())
            }
        }
    }
}

/// Index of the first `#` that begins an inline comment (preceded by
/// whitespace), if any. Mirrors common dotenv conventions: `KEY=foo#bar`
/// keeps `foo#bar`, but `KEY=foo  # bar` strips the comment.
fn find_inline_comment(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    (0..bytes.len())
        .find(|&i| bytes[i] == b'#' && i > 0 && (bytes[i - 1] == b' ' || bytes[i - 1] == b'\t'))
}

fn log_summary(r: &EnvLoadReport) {
    if r.dotenv_missing {
        tracing::info!("no .env in cwd; using shell/container env only");
    } else {
        tracing::info!(
            parsed = r.dotenv_keys_parsed,
            applied = r.dotenv_keys_applied,
            shadowed_by_shell = r.dotenv_keys_parsed.saturating_sub(r.dotenv_keys_applied),
            malformed_skipped = r.malformed_lines_skipped,
            ".env loaded"
        );
    }
    if r.rules_path_defaulted {
        tracing::info!("MODEL_MAPPER_RULES_PATH unset — defaulting to ./rules.json");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_dotenv(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
        let p = dir.join(".env");
        std::fs::write(&p, body).expect("write .env");
        p
    }

    fn lock_env() -> std::sync::MutexGuard<'static, ()> {
        use std::sync::{Mutex, OnceLock};
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Unit-level: forgiving parser must extract all 3 keys from a file
    /// whose first line has an unbalanced quote (the exact bug we hit
    /// with `AICORE_CLIENT_ID='sb-…!b540` — no closing quote).
    #[test]
    fn forgiving_parser_recovers_after_unbalanced_quote() {
        let tmp = tempdir();
        write_dotenv(
            tmp.path(),
            "BROKEN_KEY='no-closing-quote-here\n\
             GOOD_ONE=hello\n\
             GOOD_TWO=\"world\"\n",
        );
        let mut out = BTreeMap::new();
        let mut report = EnvLoadReport::default();
        forgiving_parse(
            tmp.path().join(".env").to_str().unwrap(),
            &mut out,
            &mut report,
        );
        assert_eq!(out.get("GOOD_ONE").map(String::as_str), Some("hello"));
        assert_eq!(out.get("GOOD_TWO").map(String::as_str), Some("world"));
        assert!(
            !out.contains_key("BROKEN_KEY"),
            "broken line must be skipped"
        );
        assert_eq!(report.malformed_lines_skipped, 1);
    }

    #[test]
    fn parse_value_handles_basic_forms() {
        assert_eq!(parse_value("hello").unwrap(), "hello");
        assert_eq!(parse_value("\"hello\"").unwrap(), "hello");
        assert_eq!(parse_value("'hello'").unwrap(), "hello");
        assert_eq!(parse_value("foo  # comment").unwrap(), "foo");
        // `#` without preceding whitespace is part of the value.
        assert_eq!(parse_value("foo#bar").unwrap(), "foo#bar");
        // single-quoted preserves `$` literally — important for our secret format.
        assert_eq!(parse_value("'a$b'").unwrap(), "a$b");
        // double-quoted supports escapes.
        assert_eq!(parse_value("\"a\\nb\"").unwrap(), "a\nb");
    }

    #[test]
    fn parse_value_rejects_unterminated_quotes() {
        assert!(parse_value("\"oops").is_err());
        assert!(parse_value("'oops").is_err());
    }

    #[test]
    fn is_valid_key_rules() {
        assert!(is_valid_key("FOO"));
        assert!(is_valid_key("_FOO"));
        assert!(is_valid_key("FOO_BAR_2"));
        assert!(!is_valid_key(""));
        assert!(!is_valid_key("2FOO"));
        assert!(!is_valid_key("FOO-BAR"));
    }

    /// Integration-level: end-to-end `load_env()` in a tempdir.
    /// `.env` provides A and B; shell pre-sets B; expect A from .env, B from shell.
    #[test]
    fn shell_overrides_dotenv_in_load_env() {
        let _g = lock_env();
        let tmp = tempdir();
        let prev = std::env::current_dir().unwrap();
        write_dotenv(
            tmp.path(),
            "TEST_LOADER_A=from_dotenv\nTEST_LOADER_B=from_dotenv\n",
        );

        // Set TEST_LOADER_B from shell BEFORE chdir/load.
        std::env::set_var("TEST_LOADER_B", "from_shell");
        std::env::remove_var("TEST_LOADER_A");
        std::env::set_current_dir(tmp.path()).unwrap();

        let report = load_env();

        assert_eq!(std::env::var("TEST_LOADER_A").unwrap(), "from_dotenv");
        assert_eq!(std::env::var("TEST_LOADER_B").unwrap(), "from_shell");
        assert_eq!(report.dotenv_keys_parsed, 2);
        assert_eq!(report.dotenv_keys_applied, 1);

        // cleanup
        std::env::set_current_dir(prev).unwrap();
        std::env::remove_var("TEST_LOADER_A");
        std::env::remove_var("TEST_LOADER_B");
    }

    /// `MODEL_MAPPER_RULES_PATH` defaulting only kicks in when unset and
    /// `./rules.json` exists.
    #[test]
    fn rules_path_defaulted_when_unset_and_file_present() {
        let _g = lock_env();
        let tmp = tempdir();
        let prev = std::env::current_dir().unwrap();
        std::fs::write(tmp.path().join("rules.json"), "{}").unwrap();

        std::env::remove_var(RULES_KEY);
        std::env::set_current_dir(tmp.path()).unwrap();

        let report = load_env();
        assert!(report.rules_path_defaulted);
        assert_eq!(std::env::var(RULES_KEY).unwrap(), RULES_PATH);

        std::env::set_current_dir(prev).unwrap();
        std::env::remove_var(RULES_KEY);
    }

    /// When `.env` is absent, `load_env` records the soft missing state.
    #[test]
    fn missing_dotenv_is_not_fatal() {
        let _g = lock_env();
        let tmp = tempdir();
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(tmp.path()).unwrap();

        let report = load_env();
        assert!(report.dotenv_missing);
        assert_eq!(report.dotenv_keys_parsed, 0);

        std::env::set_current_dir(prev).unwrap();
    }

    /// End-to-end `load_env()` across a `.env` whose first line is the
    /// real-world bug we hit (unbalanced single quote). Subsequent keys
    /// must still load.
    #[test]
    fn load_env_recovers_when_dotenv_first_line_unbalanced() {
        let _g = lock_env();
        let tmp = tempdir();
        let prev = std::env::current_dir().unwrap();
        write_dotenv(
            tmp.path(),
            "TEST_LOADER_BAD='no-closing\n\
             TEST_LOADER_GOOD=ok\n",
        );
        std::env::remove_var("TEST_LOADER_BAD");
        std::env::remove_var("TEST_LOADER_GOOD");
        std::env::set_current_dir(tmp.path()).unwrap();

        let report = load_env();
        // Forgiving fallback should kick in.
        assert!(report.malformed_lines_skipped >= 1);
        assert_eq!(std::env::var("TEST_LOADER_GOOD").unwrap(), "ok");
        assert!(std::env::var("TEST_LOADER_BAD").is_err());

        std::env::set_current_dir(prev).unwrap();
        std::env::remove_var("TEST_LOADER_GOOD");
    }

    // -- minimal tempdir helper (avoids adding `tempfile` as a dep) --

    fn tempdir() -> TempDirGuard {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        // include thread id so parallel tests don't collide
        let tid = format!("{:?}", std::thread::current().id());
        let tid = tid.replace(|c: char| !c.is_ascii_alphanumeric(), "");
        let p = std::env::temp_dir().join(format!("aicore-env-loader-{tid}-{nanos}"));
        std::fs::create_dir_all(&p).unwrap();
        TempDirGuard(p)
    }

    struct TempDirGuard(std::path::PathBuf);
    impl TempDirGuard {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
