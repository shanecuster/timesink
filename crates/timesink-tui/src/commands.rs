//! The non-interactive commands: writing reports and backing up the database.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use timesink_core::appmap::AppMap;
use timesink_core::db::Db;
use timesink_core::demo;
use timesink_core::model::WindowSnapshot;
use timesink_core::paths;
use timesink_core::stats;

use crate::export::{format_time, Format, ReportData};
use timesink_core::data;
use timesink_core::period::Range;

/// Short word for a period in file names: `today`, `week`, `month`, `year`, `all`, `45days`.
/// (0 days is the request for everything recorded.)
fn period_slug(days: i64) -> String {
    match days {
        0 => "all".to_string(),
        1 => "today".to_string(),
        7 => "week".to_string(),
        30 => "month".to_string(),
        365 => "year".to_string(),
        n => format!("{n}days"),
    }
}

/// The folder exports and backups go to when no path is given:
/// `~/Documents/timesink-exports`.
pub fn default_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home)
        .join("Documents")
        .join("timesink-exports"))
}

/// The first of `stem.ext`, `stem-2.ext`, `stem-3.ext`... that does not exist
/// in `dir`, so nothing is ever overwritten by accident.
pub fn free_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{stem}-{n}.{ext}")))
        .find(|p| !p.exists())
        .expect("an unused file name always exists")
}

/// Decide the file to write.
///
/// * no `out`: a free name in the default folder (created if needed);
/// * `out` is a folder (it exists, ends with `/`, or has no file extension):
///   a free name inside it, creating the folder if needed;
/// * `out` is a file path (has an extension): that file, which must not
///   exist unless `force`.
pub fn resolve_output(
    out: Option<&Path>,
    default_dir: &Path,
    stem: &str,
    ext: &str,
    force: bool,
) -> Result<PathBuf> {
    let (dir, file) = match out {
        None => (Some(default_dir.to_path_buf()), None),
        Some(p)
            if p.is_dir()
                || p.as_os_str().to_string_lossy().ends_with('/')
                || p.extension().is_none() =>
        {
            (Some(p.to_path_buf()), None)
        }
        Some(p) => (None, Some(p.to_path_buf())),
    };
    if let Some(dir) = dir {
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating folder {}", dir.display()))?;
        return Ok(free_path(&dir, stem, ext));
    }
    let file = file.expect("either a folder or a file was chosen");
    if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating folder {}", parent.display()))?;
    }
    if file.exists() && !force {
        bail!(
            "{} already exists (use --force to replace it)",
            file.display()
        );
    }
    Ok(file)
}

/// Write `text` to `path`. An existing file is only replaced when `replace`
/// is set; otherwise creating it fails rather than overwriting.
pub fn write_file(path: &Path, text: &str, replace: bool) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true);
    if replace {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("writing {}", path.display()))?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

/// Build a report for the last `days` days from the database.
pub fn collect(
    db: &Db,
    map: &AppMap,
    range: Range,
    now: i64,
    tz: &dyn Fn(i64) -> i64,
) -> Result<ReportData> {
    let (from, to) = range.bounds(now, tz);
    let intervals = db.intervals_between(from, to, None)?;
    let listening = db.listening_between(from, to, None)?;
    let report = ReportData::build_range(&intervals, &listening, map, range, now, tz);
    // Website time, only when the browser extension has recorded some.
    let sites = db.domains_between(from, to, None)?;
    if sites.is_empty() {
        return Ok(report);
    }
    let config = paths::load_domain_config_with(db).unwrap_or_default();
    let spans = data::site_spans(&sites, &intervals, &config);
    Ok(report.with_sites(&spans, &config, range, now, tz))
}

/// Local date of `now` as `YYYY-MM-DD`, for file names.
fn local_date(now: i64, tz: &dyn Fn(i64) -> i64) -> String {
    format_time(now, tz).chars().take(10).collect()
}

/// Which days an export covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportSpan {
    /// The last N days, ending today; 0 means everything recorded so far.
    Last(i64),
    /// These exact days (a past week, a quarter, a custom range).
    Between(Range),
}

/// What to export and where to put it.
pub struct ExportRequest<'a> {
    /// File format.
    pub format: Format,
    /// The days to cover.
    pub span: ExportSpan,
    /// Where to write; the default folder is used when absent.
    pub out: Option<&'a Path>,
    /// Replace an existing file.
    pub force: bool,
}

/// `timesink export`: write a report and return the file it went to.
pub fn run_export(
    db: &Db,
    map: &AppMap,
    request: &ExportRequest,
    now: i64,
    tz: &dyn Fn(i64) -> i64,
) -> Result<PathBuf> {
    let today = stats::local_day(now, tz);
    let range = match request.span {
        // "All" starts on the day of the first recorded interval.
        ExportSpan::Last(0) => match db.earliest_start()? {
            Some(t) => Range::new(stats::local_day(t, tz), today),
            None => Range::new(today, today),
        },
        ExportSpan::Last(n) => Range::ending(today, n),
        // Never past today: there is nothing to report for days that have not happened.
        ExportSpan::Between(r) => Range::new(r.first.min(today), r.last.min(today)),
    };
    let data = collect(db, map, range, now, tz)?;
    let stem = match request.span {
        ExportSpan::Last(days) => format!("timesink-{}-{}", period_slug(days), local_date(now, tz)),
        // A name made of the dates, so a report for a past period is easy to tell apart.
        ExportSpan::Between(_) => format!("timesink-{}-to-{}", data.first_date, data.last_date),
    };
    let path = resolve_output(
        request.out,
        &default_dir()?,
        &stem,
        request.format.extension(),
        request.force,
    )?;
    // `force` only matters for an explicit file; free names never exist.
    write_file(&path, &request.format.render(&data), request.force)?;
    Ok(path)
}

/// `timesink backup`: copy the database to a dated file and return its path.
pub fn run_backup(
    db: &Db,
    out: Option<&Path>,
    now: i64,
    tz: &dyn Fn(i64) -> i64,
) -> Result<PathBuf> {
    // e.g. 2026-11-07T05:30:00-05:00 -> 20261107-053000
    let stamp: String = format_time(now, tz)
        .chars()
        .take(19)
        .filter(|c| c.is_ascii_digit() || *c == 'T')
        .map(|c| if c == 'T' { '-' } else { c })
        .collect();
    let stem = format!("timesink-backup-{stamp}");
    let path = resolve_output(out, &default_dir()?, &stem, "db", false)?;
    db.backup_to(&path)
        .with_context(|| format!("writing backup {}", path.display()))?;
    Ok(path)
}

/// Demo data may only be written when the sandbox script has set `TIMESINK_SANDBOX=1`.
/// This is the guard that keeps made-up rows out of the real database: the real service and
/// a normal shell never set it.
fn check_sandbox(marker: Option<&str>) -> Result<()> {
    if marker == Some("1") {
        Ok(())
    } else {
        bail!(
            "demo-data only runs inside the sandbox (it writes made-up data). \
             Start it with: sh contrib/sandbox.sh"
        )
    }
}

/// Fill an empty sandbox database with `days` days of made-up data. Returns a one-line summary.
pub fn run_demo(days: i64, seed: u64, now: i64, tz: &dyn Fn(i64) -> i64) -> Result<String> {
    check_sandbox(std::env::var("TIMESINK_SANDBOX").ok().as_deref())?;
    let path = paths::db_path()?;
    let db = Db::open(&path, &paths::device_id())?;
    // Never pile demo data on top of existing rows (a second run would double everything).
    if !db.intervals_between(0, now + 1, None)?.is_empty() {
        bail!(
            "the sandbox database already has data; reset it first (sh contrib/sandbox.sh reset)"
        );
    }
    let data = demo::generate(now, days, seed, tz(now));
    for i in &data.intervals {
        let id = db.insert_open(
            i.start,
            &WindowSnapshot {
                app_class: i.class.clone(),
                title: i.detail.clone(),
                workspace: "1".to_string(),
            },
        )?;
        db.finish(id, i.end)?;
    }
    for (player, start, end) in &data.listening {
        let id = db.insert_listen_open(*start, player)?;
        db.finish_listen(id, *end)?;
    }
    for (site, start, end) in &data.sites {
        db.insert_domain_stretch(site, *start, *end)?;
    }
    Ok(format!(
        "made {} focus rows, {} listening rows and {} site rows over {days} days in {}",
        data.intervals.len(),
        data.listening.len(),
        data.sites.len(),
        path.display()
    ))
}

/// Remove `device` from the list of devices and say what happened.
///
/// "Keep" only writes a note (it goes out with the next sync, and works with no server).
/// "Delete" needs the server and the sync settings: if either is missing or the server cannot
/// be reached, nothing at all is changed.
pub fn run_remove_device(
    db: &Db,
    device: &str,
    removal: timesink_core::devices::Removal,
    now: i64,
) -> Result<String> {
    use timesink_core::devices::Removal;
    use timesink_sync::{self as sync, HttpRemote, SyncConfig};
    match removal {
        Removal::Keep => {
            db.remove_device(device, removal, now)?;
            Ok(format!(
                " {device} removed; its history still counts (shared at the next sync)"
            ))
        }
        Removal::Delete => {
            let path = paths::sync_conf_path()?;
            let text = std::fs::read_to_string(&path).with_context(|| {
                format!(
                    "deleting needs the sync server, but there are no sync settings at {}",
                    path.display()
                )
            })?;
            let config =
                SyncConfig::parse(&text).with_context(|| format!("reading {}", path.display()))?;
            let mut remote = HttpRemote::new(config);
            sync::remove_device(db, &mut remote, device, removal, now)
                .map_err(|e| anyhow::anyhow!("{e:#} (nothing was changed)"))?;
            Ok(format!(" {device} and all its data were deleted"))
        }
    }
}

/// `timesink sync`: upload this computer's changed days and download the others'.
/// With `status_only` nothing is sent; the setup and what is waiting are described.
pub fn run_sync(db: &Db, status_only: bool) -> Result<String> {
    use timesink_sync::{self as sync, HttpRemote, SyncConfig};
    let path = paths::sync_conf_path()?;
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "no sync settings at {} (see contrib/sync.conf.example)",
            path.display()
        )
    })?;
    let config = SyncConfig::parse(&text).with_context(|| format!("reading {}", path.display()))?;
    // The file holds a password, so mention it when others could read it.
    let mut out = String::new();
    if let Some(warning) = sync::permission_warning(&path) {
        out.push_str(&format!("warning: {warning}\n"));
    }
    if status_only {
        let devices = db.devices()?;
        out.push_str(&format!(
            "settings:   {}\nserver:     {}  database: {}  user: {}\nthis device: {}\ndevices here: {}\nwaiting to upload: {} day(s)\nlast change number: {}",
            path.display(),
            config.url,
            config.database,
            config.user,
            db.device_id(),
            devices.join(", "),
            db.dirty_count()?,
            db.sync_state("seq")?.unwrap_or_else(|| "none yet".into()),
        ));
        return Ok(out);
    }
    let mut remote = HttpRemote::new(config);
    // Share this computer's names and categories too (a problem there is only a warning).
    let own = paths::own_conf_lists().ok();
    let outcome = sync::run_with_lists(db, &mut remote, own.as_ref());
    // Remember how it went, so the interface can show "synced 2m ago" or "sync failed".
    // Whoever ran the sync (the timer, the `S` key or the command line) leaves the same
    // trace. A failure to save the note is not worth failing over.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let _ = match &outcome {
        Ok(_) => db
            .set_sync_state("last_ok", &now.to_string())
            .and_then(|_| db.set_sync_state("last_failed", "")),
        Err(_) => db.set_sync_state("last_failed", &now.to_string()),
    };
    let report = outcome?;
    out.push_str(&format!(
        "Uploaded {} day(s), removed {} from the server, downloaded {} day(s) from other devices.",
        report.uploaded, report.removed, report.downloaded
    ));
    if report.lists_uploaded || report.lists_downloaded > 0 {
        out.push_str(&format!(
            "\nNames and categories: {}{} list(s) from other devices.",
            if report.lists_uploaded {
                "uploaded yours, got "
            } else {
                "got "
            },
            report.lists_downloaded
        ));
    }
    if report.notes_uploaded || report.notes_downloaded > 0 {
        out.push_str("\nDevice notes shared.");
    }
    // Another computer took this one out of the list: say so, because nothing is uploaded.
    if let Some(removal) = report.removed_here {
        out.push_str(&format!(
            "\nThis device was removed from the device list on another computer ({}), so it no longer uploads.",
            match removal {
                timesink_core::devices::Removal::Keep => "its history is kept",
                timesink_core::devices::Removal::Delete => "its data was deleted from the server",
            }
        ));
    }
    for warning in &report.warnings {
        out.push_str(&format!("\nwarning: {warning}"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh empty folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("timesink-cmd-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn free_names_count_up_instead_of_overwriting() {
        let dir = scratch("free");
        assert_eq!(free_path(&dir, "r", "csv"), dir.join("r.csv"));
        std::fs::write(dir.join("r.csv"), "x").unwrap();
        assert_eq!(free_path(&dir, "r", "csv"), dir.join("r-2.csv"));
        std::fs::write(dir.join("r-2.csv"), "x").unwrap();
        assert_eq!(free_path(&dir, "r", "csv"), dir.join("r-3.csv"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_folder_is_created_and_used() {
        let base = scratch("default");
        let dflt = base.join("exports");
        let p = resolve_output(None, &dflt, "stem", "md", false).unwrap();
        assert_eq!(p, dflt.join("stem.md"));
        assert!(dflt.is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_output_folder_gets_a_generated_name() {
        let dir = scratch("folder");
        let p = resolve_output(Some(&dir), Path::new("/unused"), "stem", "json", false).unwrap();
        assert_eq!(p, dir.join("stem.json"));
        // A trailing slash on a folder that does not exist yet also means a folder.
        let new = dir.join("sub/");
        let p = resolve_output(Some(&new), Path::new("/unused"), "stem", "json", false).unwrap();
        assert_eq!(p, dir.join("sub").join("stem.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_without_an_extension_is_a_folder_and_one_with_is_a_file() {
        let dir = scratch("ext");
        let folder = dir.join("reports");
        let p = resolve_output(Some(&folder), Path::new("/unused"), "stem", "csv", false).unwrap();
        assert_eq!(p, folder.join("stem.csv"));
        assert!(folder.is_dir());
        let file = dir.join("deep/er/mine.csv");
        let p = resolve_output(Some(&file), Path::new("/unused"), "stem", "csv", false).unwrap();
        assert_eq!(p, file);
        assert!(dir.join("deep/er").is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_existing_file_is_protected_unless_forced() {
        let dir = scratch("force");
        let file = dir.join("mine.csv");
        std::fs::write(&file, "keep me").unwrap();
        let err = resolve_output(Some(&file), Path::new("/unused"), "s", "csv", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(
            resolve_output(Some(&file), Path::new("/unused"), "s", "csv", true).unwrap(),
            file
        );
        // write_file refuses to overwrite unless told to.
        assert!(write_file(&file, "new", false).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep me");
        write_file(&file, "new", true).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn period_names_are_short_words() {
        assert_eq!(period_slug(1), "today");
        assert_eq!(period_slug(7), "week");
        assert_eq!(period_slug(30), "month");
        assert_eq!(period_slug(45), "45days");
    }

    /// Five hours behind UTC.
    fn minus5(_: i64) -> i64 {
        -5 * 3600
    }

    #[test]
    fn export_and_backup_write_real_files() {
        use timesink_core::db::Recorder;
        use timesink_core::listen::ListenEffect;
        let dir = scratch("e2e");

        // A database with one listening row.
        let db_path = dir.join("t.db");
        let now = 100 * 86400 + 20 * 3600;
        {
            let mut rec = Recorder::new(Db::open(&db_path, "box").unwrap());
            rec.apply_listen(&[
                ListenEffect::Opened {
                    start_ts: now - 600,
                    player: "cider".into(),
                },
                ListenEffect::Closed { end_ts: now - 60 },
            ])
            .unwrap();
        }
        let db = Db::open(&db_path, "box").unwrap();
        let map = AppMap::default();

        let out = dir.join("exports");
        let request = ExportRequest {
            format: Format::Csv,
            span: ExportSpan::Last(7),
            out: Some(&out),
            force: false,
        };
        let csv = run_export(&db, &map, &request, now, &minus5).unwrap();
        assert_eq!(csv, out.join("timesink-week-1970-04-11.csv"));
        let text = std::fs::read_to_string(&csv).unwrap();
        assert!(text.contains("listening"));
        assert!(text.contains("cider"));

        // An export of exact days is named by them and holds only those days.
        let between = ExportRequest {
            format: Format::Csv,
            span: ExportSpan::Between(Range::new(98, 99)),
            out: Some(&out),
            force: false,
        };
        let past = run_export(&db, &map, &between, now, &minus5).unwrap();
        assert_eq!(past, out.join("timesink-1970-04-09-to-1970-04-10.csv"));
        // Days after today are cut off rather than reported empty.
        let future = ExportRequest {
            span: ExportSpan::Between(Range::new(99, 500)),
            ..between
        };
        let cut = run_export(&db, &map, &future, now, &minus5).unwrap();
        assert!(cut
            .to_string_lossy()
            .ends_with("1970-04-10-to-1970-04-11.csv"));

        // A second export the same day gets a new name, never overwriting.
        let again = run_export(&db, &map, &request, now, &minus5).unwrap();
        assert_eq!(again, out.join("timesink-week-1970-04-11-2.csv"));

        let backup = run_backup(&db, Some(&out), now, &minus5).unwrap();
        assert_eq!(backup, out.join("timesink-backup-19700411-150000.db"));
        // The backup is a real, readable database with the same data.
        let copy = Db::open(&backup, "box").unwrap();
        assert_eq!(
            copy.listening_since(0).unwrap(),
            db.listening_since(0).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn demo_data_is_refused_without_the_sandbox_marker() {
        assert!(check_sandbox(None).is_err());
        assert!(check_sandbox(Some("0")).is_err());
        assert!(check_sandbox(Some("")).is_err());
        assert!(check_sandbox(Some("1")).is_ok());
    }
    #[test]
    fn removing_with_keep_needs_no_server_and_this_computer_cannot_be_removed() {
        use timesink_core::devices::Removal;
        let db = Db::open_in_memory("box").unwrap();
        let message = run_remove_device(&db, "phone", Removal::Keep, 100).unwrap();
        assert!(message.contains("history still counts"));
        assert_eq!(
            db.merged_device_notes().unwrap()["phone"].removed,
            Some(Removal::Keep)
        );
        assert!(run_remove_device(&db, "box", Removal::Keep, 101).is_err());
    }
}
