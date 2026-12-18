// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Recently changed documents: when each document of a book last changed, and the windows of
//! time (`all`, the last day, week, month, or `--since`) the reader can restrict the book to.
//!
//! Nothing here is stored: every run asks git again. Inside a git repository the change time of a
//! document is the commit time of the last commit that touched it (one batched `git log`), or
//! now if it has uncommitted edits (`git status`); a document git knows nothing about, or any
//! document outside git, falls back to its file modification time.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::{event, Level};

use super::order::Chapter;
use super::Book;

/// Seconds in a minute, hour, day and week.
const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;

/// A document changed within this many seconds is marked as recent in the table of contents.
const RECENT: i64 = WEEK;

/// The windows the pager cycles through before the one from `--since`, as label and seconds.
const PRESETS: [(&str, i64); 3] = [("last 1d", DAY), ("last 1w", WEEK), ("last 30d", 30 * DAY)];

/// What `--since` was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Since {
    /// The argument as the reader wrote it, for messages and the status line.
    pub text: String,
    /// What it means.
    pub kind: SinceKind,
}

/// How a `--since` argument reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinceKind {
    /// A span of this many seconds back from now, like `3d`.
    Age(i64),
    /// A moment, in seconds since the epoch: midnight UTC of a `YYYY-MM-DD` date.
    Date(i64),
    /// A git revision; documents changed since it are those differing from it.
    Rev,
}

/// Why the changes of a book could not be worked out.
#[derive(Debug, PartialEq, Eq)]
pub enum RecentError {
    /// `--since` names a git revision but the book is not in a git repository.
    NotInGit(String),
    /// `--since` is neither a duration, a date nor a revision of the repository.
    UnknownRevision(String),
}

impl fmt::Display for RecentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecentError::NotInGit(spec) => write!(
                f,
                "--since {spec:?} is not a duration (like 3d) or a date (like 2026-12-01), and the book is not in a git repository to look it up as a revision"
            ),
            RecentError::UnknownRevision(spec) => write!(
                f,
                "--since {spec:?} is not a duration (like 3d), a date (like 2026-12-01) or a git revision"
            ),
        }
    }
}

impl std::error::Error for RecentError {}

impl Since {
    /// Read a `--since` argument: a duration (`90m`, `12h`, `3d`, `2w`), a `YYYY-MM-DD` date,
    /// or else a git revision, which is looked up later.
    pub fn parse(text: &str) -> Since {
        let kind = parse_duration(text)
            .map(SinceKind::Age)
            .or_else(|| parse_date(text).map(SinceKind::Date))
            .unwrap_or(SinceKind::Rev);
        Since {
            text: text.to_string(),
            kind,
        }
    }
}

/// The seconds in a duration like `90m`, `12h`, `3d` or `2w` (units `s`, `m`, `h`, `d`, `w`).
fn parse_duration(text: &str) -> Option<i64> {
    let unit = text.chars().last()?;
    let digits = text.get(..text.len() - unit.len_utf8())?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let scale = match unit {
        's' => 1,
        'm' => MINUTE,
        'h' => HOUR,
        'd' => DAY,
        'w' => WEEK,
        _ => return None,
    };
    digits.parse::<i64>().ok()?.checked_mul(scale)
}

/// Midnight UTC of a `YYYY-MM-DD` date, in seconds since the epoch.
fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let (year, month, day) = (
        year.parse::<i64>().ok()?,
        month.parse::<i64>().ok()?,
        day.parse::<i64>().ok()?,
    );
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=longest).contains(&day) {
        return None;
    }
    // Days from the civil date, after Howard Hinnant's algorithm.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some((era * 146_097 + day_of_era - 719_468) * DAY)
}

/// Seconds since the epoch now.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// When each document of a book last changed.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    now: i64,
    /// Change time in seconds since the epoch, by the path of the chapter.
    times: HashMap<PathBuf, i64>,
    /// Paths that differ from the `--since` revision, if one was given.
    since_rev: Option<HashSet<PathBuf>>,
}

impl Changes {
    /// Changes at `now` where each of `ages` changed that many seconds ago; for tests.
    #[cfg(test)]
    pub(crate) fn from_ages(now: i64, ages: &[(&str, i64)]) -> Changes {
        Changes {
            now,
            times: ages
                .iter()
                .map(|(path, age)| (PathBuf::from(path), now - age))
                .collect(),
            since_rev: None,
        }
    }

    /// How many seconds ago `path` changed; `None` if its time is unknown.
    pub fn age(&self, path: &Path) -> Option<i64> {
        self.times.get(path).map(|time| (self.now - time).max(0))
    }

    /// Whether `path` changed within the last week.
    pub fn is_recent(&self, path: &Path) -> bool {
        self.age(path).is_some_and(|age| age <= RECENT)
    }

    /// Collect the change times of `chapters` of a book rooted in `root`, and, for a `since`
    /// revision, which of them differ from it.
    ///
    /// Fails only if `since` is a revision git cannot resolve.
    pub fn collect(
        root: &Path,
        chapters: &[Chapter],
        since: Option<&Since>,
        now: i64,
    ) -> Result<Changes, RecentError> {
        let wants_rev = since.is_some_and(|since| since.kind == SinceKind::Rev);
        let repo = Repo::open(root);
        if wants_rev && repo.is_none() {
            let text = since.map(|since| since.text.clone()).unwrap_or_default();
            return Err(RecentError::NotInGit(text));
        }
        let mut times = HashMap::new();
        let mut since_rev = None;
        if let Some(repo) = &repo {
            // Paths as git names them, relative to the top of the repository.
            let names: HashMap<String, &Path> = chapters
                .iter()
                .filter_map(|chapter| Some((repo.name_of(&chapter.path)?, chapter.path.as_path())))
                .collect();
            let committed = repo.commit_times(root, &names);
            let uncommitted = repo.uncommitted(root);
            for (name, path) in &names {
                if uncommitted.contains(name) {
                    times.insert(path.to_path_buf(), now);
                } else if let Some(time) = committed.get(name) {
                    times.insert(path.to_path_buf(), *time);
                }
            }
            if let Some(since) = since.filter(|since| since.kind == SinceKind::Rev) {
                let Some(mut changed) = repo.changed_since(root, &since.text) else {
                    return Err(RecentError::UnknownRevision(since.text.clone()));
                };
                changed.extend(uncommitted);
                since_rev = Some(
                    names
                        .iter()
                        .filter(|(name, _)| changed.contains(*name))
                        .map(|(_, path)| path.to_path_buf())
                        .collect(),
                );
            }
        }
        for chapter in chapters {
            if !times.contains_key(&chapter.path) {
                if let Some(time) = modified_time(&chapter.path) {
                    times.insert(chapter.path.clone(), time);
                }
            }
        }
        event!(
            target: "mdcat::book",
            Level::DEBUG,
            git = repo.is_some(),
            known = times.len(),
            documents = chapters.len(),
            "Collected change times"
        );
        Ok(Changes {
            now,
            times,
            since_rev,
        })
    }
}

/// The file modification time of `path` in seconds since the epoch, if it can be read.
fn modified_time(path: &Path) -> Option<i64> {
    let modified = path.metadata().and_then(|meta| meta.modified()).ok()?;
    let elapsed = modified.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(elapsed.as_secs()).ok()
}

/// A git working tree, asked about through the `git` command.
struct Repo {
    /// The canonical top directory of the working tree.
    top: PathBuf,
}

impl Repo {
    /// The working tree containing `directory`, if it is in one and git can be run.
    fn open(directory: &Path) -> Option<Repo> {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(["rev-parse", "--show-toplevel"])
            .stderr(Stdio::null())
            .output()
            .inspect_err(|error| {
                event!(target: "mdcat::book", Level::DEBUG, "Cannot run git: {error}");
            })
            .ok()?;
        if !output.status.success() {
            event!(target: "mdcat::book", Level::DEBUG, "{} is not in a git repository", directory.display());
            return None;
        }
        let top = String::from_utf8(output.stdout).ok()?;
        let top = Path::new(top.trim_end_matches(['\n', '\r']))
            .canonicalize()
            .ok()?;
        Some(Repo { top })
    }

    /// The name git knows `path` by: relative to the top of the tree, with `/` separators.
    fn name_of(&self, path: &Path) -> Option<String> {
        let relative = path.canonicalize().ok()?;
        let relative = relative.strip_prefix(&self.top).ok()?;
        Some(
            relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
        )
    }

    /// A git command run at the top of the tree.
    fn git(&self) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.top)
            .args(["-c", "core.quotepath=false"])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// The time of the last commit that touched each of `names` below `root`, from one `git
    /// log`, which stops being read once every name has been seen.
    fn commit_times(&self, root: &Path, names: &HashMap<String, &Path>) -> HashMap<String, i64> {
        let spawned = self
            .git()
            .args(["log", "--no-color", "--no-renames", "--name-only"])
            .arg(format!("--format={LOG_MARK}%ct"))
            .arg("--")
            .arg(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()))
            .stdout(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                event!(target: "mdcat::book", Level::WARN, "Cannot run git log: {error}");
                return HashMap::new();
            }
        };
        let mut log = LogTimes::default();
        if let Some(stdout) = child.stdout.take() {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                log.feed(&line);
                if names.keys().all(|name| log.times.contains_key(name)) {
                    break;
                }
            }
        }
        // Stopping early closes the pipe; the exit status says nothing about what was read.
        let _ = child.kill();
        let _ = child.wait();
        event!(target: "mdcat::book", Level::TRACE, files = log.times.len(), "Read git log");
        log.times
    }

    /// The names of files with uncommitted changes below `root`, staged, unstaged or untracked.
    fn uncommitted(&self, root: &Path) -> HashSet<String> {
        let output = self
            .git()
            .args(["status", "--porcelain", "-z", "--no-renames", "-uall", "--"])
            .arg(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()))
            .output();
        match output {
            Ok(output) if output.status.success() => {
                parse_status(&String::from_utf8_lossy(&output.stdout))
            }
            Ok(_) | Err(_) => {
                event!(target: "mdcat::book", Level::WARN, "Cannot read git status");
                HashSet::new()
            }
        }
    }

    /// The names of files below `root` that differ between the revision `rev` and the working
    /// tree, or `None` if `rev` is not a commit.
    fn changed_since(&self, root: &Path, rev: &str) -> Option<HashSet<String>> {
        let verified = self
            .git()
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("{rev}^{{commit}}"))
            .output()
            .ok()?;
        if !verified.status.success() {
            event!(target: "mdcat::book", Level::DEBUG, "{rev:?} is not a git revision");
            return None;
        }
        let output = self
            .git()
            .args(["diff", "--name-only", "-z", "--no-renames"])
            .arg(rev)
            .arg("--")
            .arg(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()))
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(
            String::from_utf8_lossy(&output.stdout)
                .split('\0')
                .filter(|name| !name.is_empty())
                .map(ToString::to_string)
                .collect(),
        )
    }
}

/// Starts a commit's line in the log, then the commit time.
const LOG_MARK: &str = "%x01";

/// The latest commit time of each file, read line by line from `git log --name-only`.
#[derive(Debug, Default)]
struct LogTimes {
    current: Option<i64>,
    times: HashMap<String, i64>,
}

impl LogTimes {
    /// Take one line of the log: a `\x01<seconds>` header, a file name, or blank.
    fn feed(&mut self, line: &str) {
        if let Some(header) = line.strip_prefix('\u{1}') {
            self.current = header.trim().parse().ok();
        } else if let (false, Some(time)) = (line.is_empty(), self.current) {
            let latest = self.times.entry(line.to_string()).or_insert(time);
            *latest = (*latest).max(time);
        }
    }
}

/// The file names in the output of `git status --porcelain -z`, leaving out deleted files.
fn parse_status(output: &str) -> HashSet<String> {
    output
        .split('\0')
        .filter(|entry| entry.len() > 3 && !entry[..2].contains('D'))
        .map(|entry| entry[3..].to_string())
        .collect()
}

/// A span of time the book can be restricted to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Window {
    /// Every document.
    All,
    /// Documents changed within the last `seconds`.
    Last {
        /// What to call the window.
        label: String,
        /// The length of the window.
        seconds: i64,
    },
    /// Documents changed since what `--since` said.
    Since(Since),
}

impl Window {
    /// What to call the window in the status line.
    pub fn label(&self) -> String {
        match self {
            Window::All => "all".to_string(),
            Window::Last { label, .. } => label.clone(),
            Window::Since(since) => format!("since {}", since.text),
        }
    }

    /// Whether the document at `path` is inside the window.
    pub fn keeps(&self, changes: &Changes, path: &Path) -> bool {
        match self {
            Window::All => true,
            Window::Last { seconds, .. } => changes.age(path).is_some_and(|age| age <= *seconds),
            Window::Since(Since {
                kind: SinceKind::Age(seconds),
                ..
            }) => changes.age(path).is_some_and(|age| age <= *seconds),
            Window::Since(Since {
                kind: SinceKind::Date(moment),
                ..
            }) => changes.times.get(path).is_some_and(|time| time >= moment),
            Window::Since(Since {
                kind: SinceKind::Rev,
                ..
            }) => changes
                .since_rev
                .as_ref()
                .is_some_and(|changed| changed.contains(path)),
        }
    }
}

/// The index of the window to open after `active` in `windows`: the next one that is `All` or has
/// documents according to `count`, wrapping round; `None` if no other window qualifies.
pub fn next_window(
    windows: &[Window],
    active: usize,
    count: impl Fn(&Window) -> usize,
) -> Option<usize> {
    (1..windows.len())
        .map(|step| (active + step) % windows.len())
        .find(|index| matches!(windows[*index], Window::All) || count(&windows[*index]) > 0)
}

/// Everything about change times a book run needs: when documents changed and the windows the
/// reader can cycle through.
#[derive(Debug, Clone)]
pub struct Recent {
    /// When each document changed.
    pub changes: Changes,
    /// The windows `N` cycles through, `all` first.
    pub windows: Vec<Window>,
    /// The index in `windows` of the window the book opens in.
    pub active: usize,
}

impl Recent {
    /// Collect the changes of `book` and set up the windows, opening in `since` if given.
    ///
    /// Fails if `since` is a revision git cannot resolve.
    pub fn collect(book: &Book, since: Option<Since>, now: i64) -> Result<Recent, RecentError> {
        let root = if book.target.is_dir() {
            book.target.as_path()
        } else {
            book.target
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
        };
        let changes = Changes::collect(root, &book.chapters, since.as_ref(), now)?;
        Ok(Recent::new(changes, since))
    }

    /// The windows for `changes`: all, the presets, and `since` unless a preset is the same span.
    pub fn new(changes: Changes, since: Option<Since>) -> Recent {
        let mut windows = vec![Window::All];
        windows.extend(PRESETS.iter().map(|(label, seconds)| Window::Last {
            label: (*label).to_string(),
            seconds: *seconds,
        }));
        let mut active = 0;
        if let Some(since) = since {
            let same = windows.iter().position(|window| {
                matches!(
                    (window, since.kind),
                    (Window::Last { seconds, .. }, SinceKind::Age(age)) if *seconds == age
                )
            });
            active = same.unwrap_or_else(|| {
                windows.push(Window::Since(since));
                windows.len() - 1
            });
        }
        Recent {
            changes,
            windows,
            active,
        }
    }

    /// The active window.
    pub fn window(&self) -> &Window {
        &self.windows[self.active]
    }

    /// `book` restricted to the active window; `None` if no document is inside it.
    pub fn visible(&self, book: &Book) -> Option<Book> {
        book.filtered(|chapter| self.window().keeps(&self.changes, &chapter.path))
    }
}

/// A short age like `now`, `5m`, `2h`, `3d`, `6w`, `4mo` or `2y`; `-` if unknown.
pub fn format_age(age: Option<i64>) -> String {
    let Some(age) = age else {
        return "-".to_string();
    };
    match age {
        _ if age < MINUTE => "now".to_string(),
        _ if age < HOUR => format!("{}m", age / MINUTE),
        _ if age < DAY => format!("{}h", age / HOUR),
        _ if age < 14 * DAY => format!("{}d", age / DAY),
        _ if age < 60 * DAY => format!("{}w", age / WEEK),
        _ if age < 730 * DAY => format!("{}mo", age / (30 * DAY)),
        _ => format!("{}y", age / (365 * DAY)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn since(text: &str) -> SinceKind {
        Since::parse(text).kind
    }

    #[test]
    fn durations_dates_and_revisions_are_told_apart() {
        assert_eq!(since("90m"), SinceKind::Age(90 * 60));
        assert_eq!(since("12h"), SinceKind::Age(12 * 3600));
        assert_eq!(since("3d"), SinceKind::Age(3 * 86400));
        assert_eq!(since("2w"), SinceKind::Age(14 * 86400));
        assert_eq!(since("45s"), SinceKind::Age(45));
        assert_eq!(since("2026-12-01"), SinceKind::Date(1_796_083_200));
        assert_eq!(since("1970-01-02"), SinceKind::Date(86400));
        assert_eq!(since("HEAD~5"), SinceKind::Rev);
        assert_eq!(since("v1.2"), SinceKind::Rev);
        assert_eq!(since("d"), SinceKind::Rev);
        assert_eq!(since("3x"), SinceKind::Rev);
        assert_eq!(since("2026-13-01"), SinceKind::Rev);
        assert_eq!(since("2026-02-30"), SinceKind::Rev);
        assert_eq!(since("2024-02-29"), SinceKind::Date(1_709_164_800));
        assert_eq!(Since::parse("2d").text, "2d");
    }

    #[test]
    fn ages_read_short() {
        let ages = [
            (None, "-"),
            (Some(5), "now"),
            (Some(5 * 60), "5m"),
            (Some(2 * 3600 + 5), "2h"),
            (Some(3 * 86400), "3d"),
            (Some(13 * 86400), "13d"),
            (Some(14 * 86400), "2w"),
            (Some(59 * 86400), "8w"),
            (Some(100 * 86400), "3mo"),
            (Some(800 * 86400), "2y"),
        ];
        for (age, text) in ages {
            assert_eq!(format_age(age), text, "{age:?}");
        }
    }

    #[test]
    fn log_lines_keep_the_latest_time_of_each_file() {
        let mut log = LogTimes::default();
        for line in [
            "\u{1}300", "", "a.md", "dir/b.md", "", "\u{1}200", "", "a.md", "c.md", "\u{1}400", "",
            "c.md",
        ] {
            log.feed(line);
        }
        assert_eq!(log.times["a.md"], 300);
        assert_eq!(log.times["dir/b.md"], 300);
        assert_eq!(log.times["c.md"], 400);
        assert_eq!(log.times.len(), 3);
    }

    #[test]
    fn status_entries_drop_deletions_and_keep_new_and_edited_files() {
        let output = " M a.md\0?? new.md\0A  staged.md\0 D gone.md\0D  gone2.md\0";
        let names = parse_status(output);
        let mut names: Vec<_> = names.iter().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["a.md", "new.md", "staged.md"]);
    }

    fn changes(now: i64, ages: &[(&str, i64)]) -> Changes {
        Changes::from_ages(now, ages)
    }

    #[test]
    fn windows_keep_documents_by_age_date_and_revision() {
        let mut changes = changes(
            10 * DAY,
            &[("new.md", HOUR), ("mid.md", 3 * DAY), ("old.md", 9 * DAY)],
        );
        let week = Window::Last {
            label: "last 1w".into(),
            seconds: WEEK,
        };
        let keeps = |window: &Window, path: &str| window.keeps(&changes, Path::new(path));
        assert!(keeps(&Window::All, "unknown.md"));
        assert!(keeps(&week, "new.md") && keeps(&week, "mid.md"));
        assert!(!keeps(&week, "old.md") && !keeps(&week, "unknown.md"));
        let date = Window::Since(Since::parse("1970-01-05"));
        assert!(keeps(&date, "mid.md") && keeps(&date, "new.md") && !keeps(&date, "old.md"));
        let span = Window::Since(Since::parse("2d"));
        assert!(keeps(&span, "new.md") && !keeps(&span, "mid.md"));
        let rev = Window::Since(Since::parse("HEAD~1"));
        assert!(!keeps(&rev, "new.md"));
        changes.since_rev = Some(HashSet::from([PathBuf::from("old.md")]));
        let keeps = |path: &str| rev.keeps(&changes, Path::new(path));
        assert!(keeps("old.md") && !keeps("new.md"));
        assert!(changes.is_recent(Path::new("mid.md")) && !changes.is_recent(Path::new("old.md")));
    }

    #[test]
    fn windows_cycle_and_skip_empty_ones() {
        let recent = Recent::new(Changes::default(), Some(Since::parse("3d")));
        let labels: Vec<_> = recent.windows.iter().map(Window::label).collect();
        assert_eq!(
            labels,
            ["all", "last 1d", "last 1w", "last 30d", "since 3d"]
        );
        assert_eq!(recent.active, 4);

        let same = Recent::new(Changes::default(), Some(Since::parse("1w")));
        assert_eq!((same.windows.len(), same.active), (4, 2));
        assert_eq!(Recent::new(Changes::default(), None).active, 0);

        let all_have = |_: &Window| 1;
        let windows = &recent.windows;
        assert_eq!(next_window(windows, 0, all_have), Some(1));
        assert_eq!(next_window(windows, 4, all_have), Some(0));
        let only_month = |window: &Window| usize::from(window.label() == "last 30d");
        assert_eq!(next_window(windows, 0, only_month), Some(3));
        assert_eq!(next_window(windows, 3, only_month), Some(0));
        assert_eq!(next_window(&windows[..1], 0, all_have), None);
    }

    // Commit times: 2026-12-01 for old.md, 2026-12-10 for mid.md; new.md is edited uncommitted,
    // and loose.md is not tracked.
    const OLD: i64 = 1_796_083_200;
    const MID: i64 = OLD + 9 * DAY;

    fn git(directory: &Path, date: Option<i64>, args: &[&str]) {
        let mut command = Command::new("git");
        command
            .current_dir(directory)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args);
        if let Some(date) = date {
            let date = format!("{date} +0000");
            command
                .env("GIT_AUTHOR_DATE", &date)
                .env("GIT_COMMITTER_DATE", &date);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn chapter(path: PathBuf) -> Chapter {
        Chapter {
            title: String::new(),
            path,
            depth: 0,
            unlisted: false,
            generated: false,
            historical: false,
        }
    }

    #[test]
    fn git_history_and_uncommitted_edits_give_the_change_times() {
        let root = std::env::temp_dir().join(format!("mdcat-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let docs = root.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        git(&root, None, &["init", "--quiet"]);
        for name in ["old.md", "mid.md", "new.md"] {
            std::fs::write(docs.join(name), format!("# {name}\n")).unwrap();
        }
        git(&root, Some(OLD), &["add", "."]);
        git(&root, Some(OLD), &["commit", "--quiet", "-m", "first"]);
        std::fs::write(docs.join("mid.md"), "# mid changed\n").unwrap();
        git(&root, Some(MID), &["commit", "--quiet", "-am", "second"]);
        git(&root, None, &["tag", "mid"]);
        std::fs::write(docs.join("new.md"), "# new edited\n").unwrap();
        std::fs::write(docs.join("loose.md"), "# untracked\n").unwrap();

        let chapters: Vec<Chapter> = ["old.md", "mid.md", "new.md", "loose.md"]
            .iter()
            .map(|name| chapter(docs.join(name)))
            .collect();
        let now = MID + 20 * DAY;
        let collected = Changes::collect(&docs, &chapters, None, now).unwrap();
        let age = |name: &str| collected.age(&docs.join(name));
        assert_eq!(age("old.md"), Some(now - OLD));
        assert_eq!(age("mid.md"), Some(now - MID));
        assert_eq!(age("new.md"), Some(0), "uncommitted edits count as now");
        assert_eq!(age("loose.md"), Some(0), "untracked files count as now");

        // A revision keeps what differs from it, uncommitted work included.
        let tag = Since::parse("mid");
        let collected = Changes::collect(&docs, &chapters, Some(&tag), now).unwrap();
        let window = Window::Since(tag);
        let kept: Vec<_> = chapters
            .iter()
            .filter(|chapter| window.keeps(&collected, &chapter.path))
            .map(|chapter| chapter.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(kept, ["new.md", "loose.md"]);
        let first = Since::parse("HEAD~1");
        let collected = Changes::collect(&docs, &chapters, Some(&first), now).unwrap();
        assert!(Window::Since(first).keeps(&collected, &docs.join("mid.md")));

        let unknown = Since::parse("no-such-rev");
        assert_eq!(
            Changes::collect(&docs, &chapters, Some(&unknown), now).unwrap_err(),
            RecentError::UnknownRevision("no-such-rev".into())
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn outside_git_the_modification_time_is_used_and_revisions_fail() {
        let root = std::env::temp_dir().join(format!("mdcat-recent-plain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let doc = root.join("a.md");
        std::fs::write(&doc, "# a\n").unwrap();
        let chapters = [chapter(doc.clone())];
        let mut now = super::now();
        let collected = Changes::collect(&root, &chapters, None, now).unwrap();
        let age = collected.age(&doc).unwrap();
        assert!((0..60).contains(&age), "{age}");
        now += 3 * DAY;
        let collected = Changes::collect(&root, &chapters, None, now).unwrap();
        assert!(!Window::Last {
            label: String::new(),
            seconds: DAY
        }
        .keeps(&collected, &doc));
        if Repo::open(&root).is_none() {
            let rev = Since::parse("HEAD~1");
            assert_eq!(
                Changes::collect(&root, &chapters, Some(&rev), now).unwrap_err(),
                RecentError::NotInGit("HEAD~1".into())
            );
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    // frob:tests src/book/recent.rs::Recent.collect
    #[test]
    fn collect_gives_every_chapter_a_time_and_opens_in_the_since_window() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/book/long");
        let book = Book::resolve(&root, mdcat::args::BookOrder::Auto).unwrap();
        let now = now();
        let recent = Recent::collect(&book, Some(Since::parse("1d")), now).unwrap();
        assert_eq!(recent.window().label(), "last 1d");
        for chapter in &book.chapters {
            assert!(recent.changes.age(&chapter.path).is_some());
        }
        let err = Recent::collect(&book, Some(Since::parse("no-such-rev-zzz")), now);
        assert!(err.is_err());
    }
}
