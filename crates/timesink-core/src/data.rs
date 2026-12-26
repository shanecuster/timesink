//! Everything the screens show, worked out from the stored rows.
//!
//! `Snapshot::build` is a pure function: rows in, numbers out. The database is
//! only touched by `Snapshot::load`, so the maths can be tested on its own.

use crate::appmap::{AppMap, AppTotal};
use crate::db::Db;
use crate::domains::{self, DomainConfig};
use crate::model::StoredInterval;
use crate::stats::{self, Segment, Span};
use anyhow::Result;

use crate::period::{self, Range};

/// Which period is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Just today.
    Today,
    /// The last 7 days, ending today.
    Week,
    /// The last 30 days, ending today.
    Month,
    /// The last 365 days, ending today.
    Year,
    /// Everything recorded, from the first day with data until today.
    All,
    /// A calendar week, Monday to Sunday.
    CalWeek,
    /// A calendar quarter: Jan-Mar, Apr-Jun, Jul-Sep or Oct-Dec.
    Quarter,
    /// Days chosen by typing two dates (the `c` key).
    Custom,
}

impl View {
    /// All views, in tab order.
    pub const ALL: [View; 8] = [
        View::Today,
        View::Week,
        View::Month,
        View::Year,
        View::All,
        View::CalWeek,
        View::Quarter,
        View::Custom,
    ];

    /// Tab title.
    pub fn title(self) -> &'static str {
        match self {
            View::Today => "Today",
            View::Week => "7 days",
            View::Month => "30 days",
            View::Year => "Year",
            View::All => "All time",
            View::CalWeek => "Cal. week",
            View::Quarter => "Quarter",
            View::Custom => "Custom",
        }
    }

    /// How many days (including today) a rolling view covers. `None` for the views that are
    /// not a fixed-length window ending today: "All time" (it depends on when recording
    /// began) and the calendar views.
    pub fn days(self) -> Option<i64> {
        match self {
            View::Today => Some(1),
            View::Week => Some(7),
            View::Month => Some(30),
            View::Year => Some(365),
            View::All | View::CalWeek | View::Quarter | View::Custom => None,
        }
    }

    /// Does this view show months instead of a day-by-hour grid? (Too many days to list.)
    pub fn by_month(self) -> bool {
        matches!(self, View::Year | View::All | View::Quarter)
    }

    /// The days this view covers, `offset` periods back from the current one (0 = the
    /// current period, -1 = the one before, ...). `earliest_day` is the first recorded day,
    /// if any, which "All time" starts from. "All time" does not step. `custom` is the range
    /// typed for the Custom view (the last 30 days until one is chosen); stepping moves it
    /// by its own length.
    pub fn range(
        self,
        offset: i64,
        today: i64,
        earliest_day: Option<i64>,
        custom: Option<Range>,
    ) -> Range {
        match self {
            View::Today | View::Week | View::Month | View::Year => {
                let n = self.days().unwrap_or(1);
                Range::ending(today + offset * n, n)
            }
            View::All => Range::new(earliest_day.unwrap_or(today), today),
            View::CalWeek => period::calendar_week(today, offset),
            View::Quarter => period::calendar_quarter(today, offset),
            View::Custom => {
                let base = custom.unwrap_or_else(|| Range::ending(today, 30));
                let shift = offset * base.len();
                Range::new(base.first + shift, base.last + shift)
            }
        }
    }

    /// The offset after moving `delta` periods (-1 = back, 1 = forward) from `offset`, or
    /// `None` when there is nowhere to go: forward past the current period, back to a
    /// period that ends before the first recorded day, or any step in "All time".
    pub fn step(
        self,
        offset: i64,
        delta: i64,
        today: i64,
        earliest_day: Option<i64>,
        custom: Option<Range>,
    ) -> Option<i64> {
        let next = offset + delta;
        if self == View::All || next > 0 {
            return None;
        }
        let range = self.range(next, today, earliest_day, custom);
        match earliest_day {
            Some(first) if range.last < first => None,
            _ => Some(next),
        }
    }

    /// A short description of the days a view covers (`Q4 2026`, `Nov 3-9, 2026`).
    pub fn label(self, range: Range) -> String {
        match self {
            View::Quarter => period::quarter_name(range.first),
            _ => period::label(range),
        }
    }

    /// The next tab, or `None` at the last one (the tabs do not wrap round).
    pub fn next(self) -> Option<View> {
        let i = View::ALL.iter().position(|v| *v == self).unwrap_or(0);
        View::ALL.get(i + 1).copied()
    }

    /// The previous tab, or `None` at the first one (the tabs do not wrap round).
    pub fn prev(self) -> Option<View> {
        let i = View::ALL.iter().position(|v| *v == self).unwrap_or(0);
        i.checked_sub(1).map(|j| View::ALL[j])
    }
}

/// One calendar month's total, for the Year and All time views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthRow {
    /// Calendar year.
    pub year: i32,
    /// Month number, 1 to 12.
    pub month: u32,
    /// Active seconds in the month (within the period shown).
    pub total: i64,
    /// Days of the month inside the period, for the daily average.
    pub days: i64,
    /// Days that had any activity at all.
    pub active_days: i64,
}

/// One row of the heatmap: a day with its hourly activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayRow {
    /// Local day number (days since 1970-01-01).
    pub day: i64,
    /// Total active seconds that day.
    pub total: i64,
    /// Seconds of media listening that day.
    pub listening: i64,
    /// Active seconds in each hour of the day.
    pub hours: [i64; 24],
    /// What the day was made of: seconds per category, most first.
    pub categories: Vec<(String, i64)>,
}

/// A block of the day timeline with its category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineBlock {
    /// Seconds after local midnight.
    pub start: i64,
    /// Seconds after local midnight.
    pub end: i64,
    /// Category the time belongs to.
    pub category: String,
}

/// Time on one website (from the optional browser extension).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteTotal {
    /// The registered site, e.g. `github.com`.
    pub site: String,
    /// Friendly name from `domains.conf` (the site itself when unlisted).
    pub display: String,
    /// Category from `domains.conf` (`Other` when unlisted).
    pub category: String,
    /// Seconds.
    pub secs: i64,
}

/// The stretches of time each site was in front of you: the site stretches reported by the
/// extension, cut down to the times the browser was the focused, non-idle window.
/// `sites` are (site, start, end) rows; `intervals` are the ordinary focus rows.
pub fn site_spans(
    sites: &[(String, i64, i64)],
    intervals: &[StoredInterval],
    config: &DomainConfig,
) -> Vec<Span> {
    let domain: Vec<Span> = sites
        .iter()
        .map(|(site, start, end)| Span {
            start: *start,
            end: *end,
            key: site.clone(),
        })
        .collect();
    let focus: Vec<Span> = intervals
        .iter()
        .filter(|i| config.is_browser(&i.app_class))
        .map(|i| Span {
            start: i.start_ts,
            end: i.end_ts,
            key: i.app_class.clone(),
        })
        .collect();
    domains::intersect(&domain, &focus)
}

/// Per-site totals (names and categories applied) for the stretches in `spans`, clipped to
/// `[from, to)`, biggest first.
pub fn site_totals(spans: &[Span], config: &DomainConfig, from: i64, to: i64) -> Vec<SiteTotal> {
    let clipped: Vec<Span> = spans
        .iter()
        .filter_map(|s| {
            let (start, end) = (s.start.max(from), s.end.min(to));
            (end > start).then(|| Span {
                start,
                end,
                key: s.key.clone(),
            })
        })
        .collect();
    domains::totals(&clipped)
        .into_iter()
        .map(|(site, secs)| {
            let info = config.sites.lookup(&site);
            SiteTotal {
                site,
                display: info.display,
                category: info.category,
                secs,
            }
        })
        .collect()
}

/// All numbers for one screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The period shown.
    pub view: View,
    /// Local day number of today.
    pub today: i64,
    /// The days the numbers cover (the last one is usually today).
    pub range: Range,
    /// Total active seconds in the period.
    pub total: i64,
    /// Seconds per category, biggest first.
    pub categories: Vec<(String, i64)>,
    /// Seconds per application (display names), biggest first.
    pub apps: Vec<AppTotal>,
    /// One row per day, oldest first.
    pub days: Vec<DayRow>,
    /// One row per calendar month, oldest first (used by the Year and All time views).
    pub months: Vec<MonthRow>,
    /// Blocks of today (only filled for the Today view).
    pub timeline: Vec<TimelineBlock>,
    /// Seconds of listening per player, biggest first.
    pub listening: Vec<(String, i64)>,
    /// Total listening seconds in the period.
    pub listening_total: i64,
    /// Seconds since local midnight right now (for the "now" marker).
    pub now_secs: i64,
    /// Time on websites, biggest first. Empty unless the browser extension is in use.
    pub sites: Vec<SiteTotal>,
    /// Active seconds on each of the 7 days before the period (oldest first), to compare
    /// today with. Only filled by `load` for the Today view; empty otherwise.
    pub history: Vec<i64>,
    /// The same 7 days hour by hour (oldest first), for the week-by-hour heat strip.
    pub history_hours: Vec<[i64; 24]>,
    /// The period just before this one (see [`Range::comparison`]). Filled by `load` for every
    /// view except Today, All time and Quarter.
    pub previous: Option<Previous>,
    /// Seconds per category over the 7 days before the period, to compare today with
    /// (divide by 7 for a daily average). Only filled by `load` for the Today view.
    pub history_categories: Vec<(String, i64)>,
    /// The busiest apps over those 7 days and the period itself. Only filled by `load` for
    /// the Today view.
    pub week_apps: Vec<AppTotal>,
    /// The busiest websites over the same days. Filled by `attach_week_sites`.
    pub week_sites: Vec<SiteTotal>,
    /// Best day, best week and streak over everything recorded. Only filled by `load` for
    /// the Today view, and only when there is anything recorded.
    pub records: Option<Records>,
    /// Active seconds per device in the period, most first. Only filled by `load`, and
    /// only when the "all devices" view is shown; empty otherwise.
    pub devices: Vec<(String, i64)>,
}

/// The period just before the one shown, for "this week vs last week" comparisons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Previous {
    /// The days it covers.
    pub range: Range,
    /// Active seconds in it.
    pub total: i64,
    /// Days of it with any activity.
    pub active_days: i64,
    /// Seconds per category, most first.
    pub categories: Vec<(String, i64)>,
}

impl Range {
    /// The stretch to compare this period with, or `None` when there is no sensible one.
    /// It is as long as the part of this period that has passed, and starts one period length
    /// earlier, so a calendar week that is half over is compared with the first half of the
    /// week before and not with all of it.
    pub fn comparison(&self, today: i64) -> Option<Range> {
        let length = self.last - self.first + 1;
        let elapsed = self.last.min(today) - self.first + 1;
        if elapsed < 1 {
            return None;
        }
        let first = self.first - length;
        Some(Range::new(first, first + elapsed - 1))
    }
}

/// The stretch to compare `range` (shown in `view`) with, or `None` for views with nothing
/// to compare against. Calendar views line up with the same days of the calendar period
/// before: a week that is Monday to Friday so far is compared with the Monday to Friday of
/// the week before, and a quarter that is 20 days old with the first 20 days of the last one.
/// Every other view uses [`Range::comparison`].
pub fn comparison_for(view: View, range: Range, today: i64) -> Option<Range> {
    let elapsed = range.last.min(today) - range.first + 1;
    if elapsed < 1 {
        return None;
    }
    match view {
        View::Today | View::All => None,
        View::CalWeek => {
            let first = range.first - 7;
            Some(Range::new(first, first + elapsed - 1))
        }
        View::Quarter => {
            // The first day of the quarter before: three months earlier.
            use chrono::Datelike;
            let start = crate::period::date_of(range.first)?;
            let (year, month) = if start.month() <= 3 {
                (start.year() - 1, start.month() + 9)
            } else {
                (start.year(), start.month() - 3)
            };
            let first = crate::period::day_of(chrono::NaiveDate::from_ymd_opt(year, month, 1)?);
            Some(Range::new(first, first + elapsed - 1))
        }
        _ => range.comparison(today),
    }
}

/// Highlights over everything that was ever recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Records {
    /// The busiest single day: (local day number, active seconds).
    pub best_day: (i64, i64),
    /// The busiest run of 7 days in a row: (first local day, active seconds).
    pub best_week: (i64, i64),
    /// Days in a row with activity, counting back from today (or from yesterday while
    /// today has nothing yet).
    pub streak: i64,
    /// Days with any activity at all.
    pub active_days: i64,
    /// Active seconds over everything.
    pub total: i64,
}

impl Records {
    /// Work the records out from every recorded span, up to and including local day `today`.
    /// `None` when there is nothing recorded.
    pub fn from_spans(spans: &[Span], today: i64, tz: &dyn Fn(i64) -> i64) -> Option<Records> {
        let first = spans.iter().map(|s| stats::local_day(s.start, tz)).min()?;
        // One total per day, with the quiet days in between as zeros.
        let totals: Vec<i64> = stats::per_day(spans, first, today.max(first), tz)
            .iter()
            .map(|d| d.total())
            .collect();
        // Earliest wins a tie, so a record is not "broken" by an equal day.
        let (best_index, best_secs) =
            totals
                .iter()
                .enumerate()
                .fold(
                    (0usize, 0i64),
                    |best, (i, s)| if *s > best.1 { (i, *s) } else { best },
                );
        // The best 7 days in a row: slide a window along the days.
        let mut best_week = (first, 0i64);
        let mut window = 0i64;
        for (i, secs) in totals.iter().enumerate() {
            window += secs;
            if i >= 7 {
                window -= totals[i - 7];
            }
            if window > best_week.1 {
                best_week = (first + (i as i64 - 6).max(0), window);
            }
        }
        // Count back from today; an empty today does not break a streak that is still alive.
        let mut streak = 0;
        let mut index = totals.len();
        if totals.last() == Some(&0) {
            index -= 1;
        }
        while index > 0 && totals[index - 1] > 0 {
            streak += 1;
            index -= 1;
        }
        Some(Records {
            best_day: (first + best_index as i64, best_secs),
            best_week,
            streak,
            active_days: totals.iter().filter(|s| **s > 0).count() as i64,
            total: totals.iter().sum(),
        })
    }
}

/// Longest quiet gap that still counts as one stretch of work (5 minutes).
const STRETCH_GAP_SECS: i64 = 300;

/// A few numbers about one day, worked out from a snapshot of the Today view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DayStats {
    /// Seconds after local midnight of the first activity today.
    pub first: Option<i64>,
    /// Seconds after local midnight of the end of the last activity today.
    pub last: Option<i64>,
    /// The longest run of activity with no pause longer than five minutes, in seconds.
    pub longest_stretch: i64,
    /// The busiest hour of the day (0 to 23) and its active seconds.
    pub busiest_hour: Option<(usize, i64)>,
    /// How many different hours had any activity.
    pub active_hours: usize,
    /// Today's total minus yesterday's, when there is a yesterday to compare with.
    pub vs_yesterday: Option<i64>,
    /// The average total of the 7 days before today, when any of them had activity.
    pub week_average: Option<i64>,
}

impl Snapshot {
    /// Numbers about the day at the end of the period: first and last activity, the
    /// longest stretch, the busiest hour, and how the day compares with the days before.
    pub fn day_stats(&self) -> DayStats {
        let mut stats = DayStats::default();
        // Timeline blocks are per category and can touch or overlap, so sort by start
        // and merge them into runs before measuring.
        let mut blocks: Vec<(i64, i64)> = self.timeline.iter().map(|b| (b.start, b.end)).collect();
        blocks.sort_unstable();
        stats.first = blocks.first().map(|b| b.0);
        stats.last = blocks.iter().map(|b| b.1).max();
        let mut run: Option<(i64, i64)> = None;
        for (start, end) in blocks {
            run = match run {
                // Close enough to the current run: stretch it.
                Some((from, to)) if start - to <= STRETCH_GAP_SECS => Some((from, to.max(end))),
                Some((from, to)) => {
                    stats.longest_stretch = stats.longest_stretch.max(to - from);
                    Some((start, end))
                }
                None => Some((start, end)),
            };
        }
        if let Some((from, to)) = run {
            stats.longest_stretch = stats.longest_stretch.max(to - from);
        }
        if let Some(day) = self.days.last() {
            stats.active_hours = day.hours.iter().filter(|s| **s > 0).count();
            stats.busiest_hour = day
                .hours
                .iter()
                .enumerate()
                .filter(|(_, s)| **s > 0)
                .max_by_key(|(h, s)| (**s, std::cmp::Reverse(*h)))
                .map(|(h, s)| (h, *s));
            let today = day.total;
            stats.vs_yesterday = self
                .history
                .last()
                .filter(|_| !self.history.is_empty())
                .map(|y| today - y);
        }
        let sum: i64 = self.history.iter().sum();
        if sum > 0 {
            stats.week_average = Some(sum / self.history.len() as i64);
        }
        stats
    }
}

impl Snapshot {
    /// Does this screen sum up by month instead of listing days? The Year, All time and
    /// Quarter views always do; a custom range does once it is too long to list.
    pub fn by_month(&self) -> bool {
        self.view.by_month() || (self.view == View::Custom && self.range.len() > 31)
    }

    /// Does the period include today, so "now" markers and today's chart make sense?
    pub fn is_live(&self) -> bool {
        self.range.last == self.today
    }

    /// Fill in the website time for this snapshot's period (a no-op when the extension has
    /// recorded nothing). Kept apart from `load` so the app maps stay the only thing that
    /// function needs.
    pub fn attach_sites(
        &mut self,
        db: &Db,
        config: &DomainConfig,
        device: Option<&str>,
        now: i64,
        tz: &dyn Fn(i64) -> i64,
    ) -> Result<()> {
        let (from, to) = self.range.bounds(now, tz);
        let rows = db.domains_between(from, to, device)?;
        if rows.is_empty() {
            self.sites.clear();
            return Ok(());
        }
        let intervals = db.intervals_between(from, to, device)?;
        let spans = site_spans(&rows, &intervals, config);
        self.sites = site_totals(&spans, config, from, to);
        Ok(())
    }

    /// Fill in the busiest websites over the 7 days before the period and the period itself
    /// (for the Today view's "this week" panel). Like `attach_sites`, nothing happens when
    /// the extension has recorded nothing.
    pub fn attach_week_sites(
        &mut self,
        db: &Db,
        config: &DomainConfig,
        device: Option<&str>,
        now: i64,
        tz: &dyn Fn(i64) -> i64,
    ) -> Result<()> {
        self.week_sites.clear();
        if self.view != View::Today {
            return Ok(());
        }
        let week = Range::ending(self.range.last, 8);
        let (from, to) = week.bounds(now, tz);
        let rows = db.domains_between(from, to, device)?;
        if rows.is_empty() {
            return Ok(());
        }
        let intervals = db.intervals_between(from, to, device)?;
        let spans = site_spans(&rows, &intervals, config);
        self.week_sites = site_totals(&spans, config, from, to);
        Ok(())
    }

    /// Read the rows for `view` over `range` from the database and work out the numbers.
    pub fn load(
        db: &Db,
        map: &AppMap,
        view: View,
        range: Range,
        device: Option<&str>,
        now: i64,
        tz: &dyn Fn(i64) -> i64,
    ) -> Result<Snapshot> {
        // Read from the start of the first day to the end of the last (or to now).
        let (from, to) = range.bounds(now, tz);
        let spans: Vec<Span> = db
            .intervals_between(from, to, device)?
            .into_iter()
            .map(|i| Span {
                start: i.start_ts,
                end: i.end_ts,
                key: i.app_class,
            })
            .collect();
        let listening: Vec<Span> = db
            .listening_between(from, to, device)?
            .into_iter()
            .map(|(player, start, end)| Span {
                start,
                end,
                key: player,
            })
            .collect();
        let mut snapshot = Snapshot::build_days(&spans, &listening, map, view, range, now, tz);
        // The extras that need more than this period's spans.
        if device.is_none() {
            snapshot.devices = db.device_totals_between(from, to)?;
        }
        {
            if let Some(prev_range) = comparison_for(view, range, stats::local_day(now, tz)) {
                let (p_from, p_to) = prev_range.bounds(now, tz);
                let prev_spans: Vec<Span> = db
                    .intervals_between(p_from, p_to, device)?
                    .into_iter()
                    .map(|i| Span {
                        start: i.start_ts,
                        end: i.end_ts,
                        key: i.app_class,
                    })
                    .collect();
                let built =
                    Snapshot::build_days(&prev_spans, &[], map, View::Week, prev_range, now, tz);
                snapshot.previous = Some(Previous {
                    range: prev_range,
                    total: built.total,
                    active_days: built.days.iter().filter(|d| d.total > 0).count() as i64,
                    categories: built.categories,
                });
            }
        }
        if view == View::Today {
            let before = Range::ending(range.first - 1, 7);
            let (h_from, h_to) = before.bounds(now, tz);
            let past: Vec<Span> = db
                .intervals_between(h_from, h_to, device)?
                .into_iter()
                .map(|i| Span {
                    start: i.start_ts,
                    end: i.end_ts,
                    key: i.app_class,
                })
                .collect();
            // One pass gives the hour-by-hour grid; each day's total is the sum of its hours.
            snapshot.history_hours = stats::hour_grid(&past, before.first, before.last, tz);
            snapshot.history = snapshot
                .history_hours
                .iter()
                .map(|hours| hours.iter().sum())
                .collect();
            // What the 7 days were made of, and the busiest apps once today is added.
            snapshot.history_categories =
                Snapshot::build_days(&past, &[], map, View::Week, before, now, tz).categories;
            let mut week_spans = past;
            week_spans.extend(spans.iter().cloned());
            snapshot.week_apps = Snapshot::build_days(
                &week_spans,
                &[],
                map,
                View::Week,
                Range::ending(range.last, 8),
                now,
                tz,
            )
            .apps;
            // Records look at everything, so they read the whole history once.
            let everything: Vec<Span> = db
                .intervals_between(0, to, device)?
                .into_iter()
                .map(|i| Span {
                    start: i.start_ts,
                    end: i.end_ts,
                    key: i.app_class,
                })
                .collect();
            snapshot.records = Records::from_spans(&everything, range.last, tz);
        }
        Ok(snapshot)
    }

    /// `load` for the view's usual period, the one that ends today ("All time" starts at
    /// the first recorded interval, or is just today if there is none).
    pub fn load_default(
        db: &Db,
        map: &AppMap,
        view: View,
        device: Option<&str>,
        now: i64,
        tz: &dyn Fn(i64) -> i64,
    ) -> Result<Snapshot> {
        let today = stats::local_day(now, tz);
        let earliest = db.earliest_start()?.map(|t| stats::local_day(t, tz));
        Snapshot::load(
            db,
            map,
            view,
            view.range(0, today, earliest, None),
            device,
            now,
            tz,
        )
    }

    /// Work out every number from the spans for the current period of `view` (the one that
    /// ends today). No database or clock is involved, so the screens' tests and other
    /// programs can build a snapshot from plain spans.
    pub fn build(
        spans: &[Span],
        listening: &[Span],
        map: &AppMap,
        view: View,
        now: i64,
        tz: &dyn Fn(i64) -> i64,
    ) -> Snapshot {
        let today = stats::local_day(now, tz);
        let range = match view {
            // The calendar views are their own stretch of days, not "N days ending today".
            View::CalWeek | View::Quarter => view.range(0, today, None, None),
            _ => Range::ending(today, view.days().unwrap_or(365)),
        };
        Snapshot::build_days(spans, listening, map, view, range, now, tz)
    }

    /// Like `build`, but for any run of days (used by exports and the screens).
    /// `view` only decides whether the day timeline is filled in.
    pub fn build_days(
        spans: &[Span],
        listening: &[Span],
        map: &AppMap,
        view: View,
        range: Range,
        now: i64,
        tz: &dyn Fn(i64) -> i64,
    ) -> Snapshot {
        let today = stats::local_day(now, tz);
        let (first, last) = (range.first, range.last);

        // Per-day raw app totals, the hour grid and the listening per day.
        let per_day = stats::per_day(spans, first, last, tz);
        let grid = stats::hour_grid(spans, first, last, tz);
        let listen_days = stats::per_day(listening, first, last, tz);

        // Whole-period totals per raw app class, then names and categories.
        let mut raw: std::collections::HashMap<&str, i64> = std::collections::HashMap::new();
        for day in &per_day {
            for (key, secs) in &day.by_key {
                *raw.entry(key.as_str()).or_insert(0) += secs;
            }
        }
        let raw: Vec<(String, i64)> = raw.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let (apps, categories) = map.group(&raw);

        let days: Vec<DayRow> = per_day
            .iter()
            .zip(grid.iter())
            .zip(listen_days.iter())
            .map(|((d, hours), l)| DayRow {
                day: d.day,
                total: d.total(),
                listening: l.total(),
                hours: *hours,
                categories: map.group(&d.by_key).1,
            })
            .collect();

        // Listening per player over the whole period.
        let mut players: std::collections::HashMap<&str, i64> = std::collections::HashMap::new();
        for day in &listen_days {
            for (player, secs) in &day.by_key {
                *players.entry(player.as_str()).or_insert(0) += secs;
            }
        }
        let mut listening_by_player: Vec<(String, i64)> = players
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        listening_by_player.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let listening_total = listening_by_player.iter().map(|(_, s)| s).sum();

        let months = month_rows(&days);

        let timeline = if view == View::Today {
            stats::day_segments(spans, last, tz)
                .into_iter()
                .map(|Segment { start, end, key }| TimelineBlock {
                    start,
                    end,
                    category: map.lookup(&key).category,
                })
                .collect()
        } else {
            Vec::new()
        };

        Snapshot {
            view,
            today,
            range,
            total: days.iter().map(|d| d.total).sum(),
            categories,
            apps,
            days,
            months,
            timeline,
            listening: listening_by_player,
            listening_total,
            now_secs: (now + tz(now)).rem_euclid(86400),
            sites: Vec::new(),
            history: Vec::new(),
            history_hours: Vec::new(),
            history_categories: Vec::new(),
            previous: None,
            week_apps: Vec::new(),
            week_sites: Vec::new(),
            records: None,
            devices: Vec::new(),
        }
    }
}

/// Group day rows into calendar months (oldest first).
fn month_rows(days: &[DayRow]) -> Vec<MonthRow> {
    use chrono::Datelike;
    let mut out: Vec<MonthRow> = Vec::new();
    for d in days {
        // `day` is a local day number, so reading it as UTC gives the local calendar date.
        let Some(date) = chrono::DateTime::from_timestamp(d.day * 86400, 0) else {
            continue;
        };
        let (year, month) = (date.year(), date.month());
        match out.last_mut() {
            Some(m) if m.year == year && m.month == month => {
                m.total += d.total;
                m.days += 1;
                m.active_days += i64::from(d.total > 0);
            }
            _ => out.push(MonthRow {
                year,
                month,
                total: d.total,
                days: 1,
                active_days: i64::from(d.total > 0),
            }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTC for the tests.
    fn utc(_: i64) -> i64 {
        0
    }

    /// A map like a real config.
    fn map() -> AppMap {
        AppMap::from_conf("zen zen Browser\nwezterm wezterm Terminal\n")
    }

    fn span(start: i64, end: i64, key: &str) -> Span {
        Span {
            start,
            end,
            key: key.into(),
        }
    }

    #[test]
    fn totals_names_and_categories_are_worked_out() {
        // "Now" is 10:00 on day 3.
        let now = 3 * 86400 + 10 * 3600;
        let spans = [
            span(3 * 86400 + 3600, 3 * 86400 + 7200, "zen"),
            span(3 * 86400 + 7200, 3 * 86400 + 7800, "wezterm"),
            span(3 * 86400 + 8000, 3 * 86400 + 8100, "mystery"),
        ];
        let snap = Snapshot::build(&spans, &[], &map(), View::Today, now, &utc);
        assert_eq!(snap.total, 3600 + 600 + 100);
        assert_eq!(snap.categories[0], ("Browser".to_string(), 3600));
        assert_eq!(snap.categories.last().unwrap().0, "Other");
        assert_eq!(snap.apps[0].display, "zen");
        assert_eq!(snap.days.len(), 1);
        assert_eq!(snap.now_secs, 10 * 3600);
        assert_eq!(snap.timeline.len(), 3);
        assert_eq!(snap.timeline[1].category, "Terminal");
    }

    #[test]
    fn week_has_seven_days_oldest_first_and_no_timeline() {
        let now = 20 * 86400 + 100;
        let snap = Snapshot::build(&[], &[], &map(), View::Week, now, &utc);
        assert_eq!(snap.days.len(), 7);
        assert_eq!(snap.days[0].day, 14);
        assert_eq!(snap.days[6].day, 20);
        assert!(snap.timeline.is_empty());
        assert_eq!(snap.total, 0);
    }

    #[test]
    fn time_before_the_period_is_ignored() {
        let now = 20 * 86400 + 100;
        // A row ten days ago does not count in the 7-day view...
        let old = [span(10 * 86400, 10 * 86400 + 500, "zen")];
        assert_eq!(
            Snapshot::build(&old, &[], &map(), View::Week, now, &utc).total,
            0
        );
        // ...but does in the 30-day view.
        assert_eq!(
            Snapshot::build(&old, &[], &map(), View::Month, now, &utc).total,
            500
        );
    }

    #[test]
    fn listening_is_kept_apart_from_the_totals() {
        let now = 5 * 86400 + 12 * 3600;
        let focus = [span(5 * 86400, 5 * 86400 + 100, "zen")];
        let music = [
            span(5 * 86400, 5 * 86400 + 600, "cider"),
            span(5 * 86400 + 700, 5 * 86400 + 760, "mpv"),
        ];
        let snap = Snapshot::build(&focus, &music, &map(), View::Today, now, &utc);
        assert_eq!(snap.total, 100);
        assert_eq!(snap.listening_total, 660);
        assert_eq!(snap.listening[0], ("cider".to_string(), 600));
        assert_eq!(snap.days[0].listening, 660);
    }

    #[test]
    fn any_number_of_days_can_be_built() {
        let now = 50 * 86400 + 100;
        let old = [span(40 * 86400, 40 * 86400 + 500, "zen")];
        // 10 days back is 11 days ago at most: inside 14 days, outside 7.
        let snap = Snapshot::build_days(
            &old,
            &[],
            &map(),
            View::Month,
            Range::ending(now / 86400, 14),
            now,
            &utc,
        );
        assert_eq!(snap.days.len(), 14);
        assert_eq!(snap.total, 500);
        let snap = Snapshot::build_days(
            &old,
            &[],
            &map(),
            View::Month,
            Range::ending(now / 86400, 7),
            now,
            &utc,
        );
        assert_eq!(snap.total, 0);
    }

    #[test]
    fn tabs_step_one_at_a_time() {
        assert_eq!(View::Today.next(), Some(View::Week));
        assert_eq!(View::Month.next(), Some(View::Year));
        assert_eq!(View::All.next(), Some(View::CalWeek));
        assert_eq!(View::Quarter.next(), Some(View::Custom));
        assert_eq!(View::Custom.prev(), Some(View::Quarter));
    }

    #[test]
    fn tabs_stop_at_both_ends() {
        // Neither end wraps round to the other.
        assert_eq!(View::Custom.next(), None);
        assert_eq!(View::Today.prev(), None);
    }

    #[test]
    fn a_snapshot_remembers_the_days_it_covers() {
        let now = 100 * 86400 + 5000;
        let snap = Snapshot::build(&[], &[], &map(), View::Week, now, &utc);
        assert_eq!(
            snap.range,
            Range {
                first: 94,
                last: 100
            }
        );
        assert_eq!(snap.days.len(), 7);
        // A range that ended earlier is read as given, not as "ending today".
        let past =
            Snapshot::build_days(&[], &[], &map(), View::Week, Range::new(10, 12), now, &utc);
        assert_eq!(
            past.range,
            Range {
                first: 10,
                last: 12
            }
        );
        assert_eq!(
            past.days.iter().map(|d| d.day).collect::<Vec<_>>(),
            vec![10, 11, 12]
        );
        assert_eq!(past.today, 100);
        // The rolling windows end today; "All time" starts at the first recorded day.
        assert_eq!(
            View::Month.range(0, 100, None, None),
            Range {
                first: 71,
                last: 100
            }
        );
        assert_eq!(
            View::All.range(0, 100, Some(40), None),
            Range {
                first: 40,
                last: 100
            }
        );
        assert_eq!(
            View::All.range(0, 100, None, None),
            Range {
                first: 100,
                last: 100
            }
        );
    }

    #[test]
    fn tabs_walk_through_every_view_and_back() {
        let mut v = View::Today;
        let mut seen = vec![v];
        while let Some(n) = v.next() {
            seen.push(n);
            v = n;
        }
        assert_eq!(seen, View::ALL.to_vec());
        for view in View::ALL {
            if let Some(n) = view.next() {
                assert_eq!(n.prev(), Some(view));
            }
        }
    }

    #[test]
    fn views_step_back_a_period_at_a_time() {
        // Rolling windows move by their own length: the 7 days before the last 7.
        assert_eq!(
            View::Week.range(-1, 100, None, None),
            Range {
                first: 87,
                last: 93
            }
        );
        assert_eq!(
            View::Today.range(-1, 100, None, None),
            Range {
                first: 99,
                last: 99
            }
        );
        // Day 100 is a Saturday (1970-01-01 was a Thursday), so this calendar week is Mon 95 to today.
        assert_eq!(
            View::CalWeek.range(0, 100, None, None),
            Range {
                first: 95,
                last: 100
            }
        );
        assert_eq!(
            View::CalWeek.range(-1, 100, None, None),
            Range {
                first: 88,
                last: 94
            }
        );
        // Stepping goes back, never forward past the current period, and never into
        // periods that ended before the first recorded day.
        assert_eq!(View::Week.step(0, -1, 100, Some(50), None), Some(-1));
        assert_eq!(View::Week.step(-1, 1, 100, Some(50), None), Some(0));
        assert_eq!(View::Week.step(0, 1, 100, Some(50), None), None);
        assert_eq!(View::Week.step(-6, -1, 100, Some(60), None), None);
        assert_eq!(View::Week.step(-1, -1, 100, None, None), Some(-2));
        // "All time" is one fixed period.
        assert_eq!(View::All.step(0, -1, 100, Some(50), None), None);
    }

    #[test]
    fn the_custom_view_uses_the_chosen_days_and_steps_by_their_length() {
        let chosen = Range::new(60, 69);
        // Until a range is chosen it shows the last 30 days.
        assert_eq!(
            View::Custom.range(0, 100, None, None),
            Range {
                first: 71,
                last: 100
            }
        );
        assert_eq!(View::Custom.range(0, 100, None, Some(chosen)), chosen);
        // One step back moves a 10-day range by 10 days; forward is the range itself again.
        assert_eq!(
            View::Custom.range(-1, 100, None, Some(chosen)),
            Range::new(50, 59)
        );
        assert_eq!(
            View::Custom.step(0, -1, 100, Some(1), Some(chosen)),
            Some(-1)
        );
        // Not before the first recorded day.
        assert_eq!(View::Custom.step(0, -1, 100, Some(65), Some(chosen)), None);
        // Short custom ranges list their days, long ones sum by month.
        let snap = |r: Range| Snapshot::build_days(&[], &[], &map(), View::Custom, r, 0, &utc);
        assert!(!snap(Range::new(60, 90)).by_month());
        assert!(snap(Range::new(60, 91)).by_month());
        assert!(
            !Snapshot::build_days(&[], &[], &map(), View::Week, Range::new(1, 100), 0, &utc)
                .by_month()
        );
    }

    #[test]
    fn the_quarter_view_sums_by_month_and_is_named_by_quarter() {
        assert!(View::Quarter.by_month());
        assert!(!View::CalWeek.by_month());
        let today = period::day_of(chrono::NaiveDate::from_ymd_opt(2026, 11, 11).unwrap());
        let range = View::Quarter.range(0, today, None, None);
        assert_eq!(View::Quarter.label(range), "Q4 2026");
        assert_eq!(
            View::CalWeek.label(View::CalWeek.range(0, today, None, None)),
            "Nov 9-11, 2026"
        );
        // A past quarter reads as a whole quarter, and its snapshot lists those days only.
        let past = View::Quarter.range(-1, today, None, None);
        let snap = Snapshot::build_days(&[], &[], &map(), View::Quarter, past, 0, &utc);
        assert_eq!(snap.days.len() as i64, past.len());
        assert_eq!(past.len(), 92);
        assert!(!snap.is_live());
    }

    #[test]
    fn year_covers_365_days_and_sums_by_month() {
        // 2026-11-09 12:00 UTC; spans on 2026-11-01 (1h), 2026-10-31 (30m), 2025-12-15 (2h)
        // and one just outside the 365-day window.
        let now = 1_794_225_600;
        let day = |y: i32, m: u32, d: u32| {
            chrono::NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(10, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp()
        };
        let spans = vec![
            span(day(2026, 11, 1), day(2026, 11, 1) + 3600, "zen"),
            span(day(2026, 10, 31), day(2026, 10, 31) + 1800, "zen"),
            span(day(2025, 12, 15), day(2025, 12, 15) + 7200, "zen"),
            span(day(2025, 11, 1), day(2025, 11, 1) + 600, "zen"),
        ];
        let snap = Snapshot::build_days(
            &spans,
            &[],
            &map(),
            View::Year,
            Range::ending(now / 86400, 365),
            now,
            &utc,
        );
        assert_eq!(snap.days.len(), 365);
        assert_eq!(snap.total, 3600 + 1800 + 7200);
        let months: Vec<(i32, u32, i64)> = snap
            .months
            .iter()
            .map(|m| (m.year, m.month, m.total))
            .collect();
        // Oldest first; Nov 2025 is outside the window apart from days in it, which have no data.
        assert_eq!(months.last(), Some(&(2026, 11, 3600)));
        assert!(months.contains(&(2026, 10, 1800)));
        assert!(months.contains(&(2025, 12, 7200)));
        // Months are in time order and the days add up to the total.
        assert!(months
            .windows(2)
            .all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1)));
        assert_eq!(snap.months.iter().map(|m| m.days).sum::<i64>(), 365);
        let dec = snap.months.iter().find(|m| m.month == 12 && m.year == 2025);
        assert_eq!(dec.map(|m| m.active_days), Some(1));
    }

    #[test]
    fn all_time_starts_at_the_first_recorded_day() {
        let db = Db::open_in_memory("box").unwrap();
        let now = 1_794_225_600; // 2026-11-09 12:00 UTC
                                 // Nothing recorded: just today, nothing to show.
        let empty = Snapshot::load_default(&db, &map(), View::All, None, now, &utc).unwrap();
        assert_eq!(empty.days.len(), 1);
        assert_eq!(empty.total, 0);
        // Data from 10 days ago: the view reaches back exactly that far.
        let start = now - 10 * 86400;
        db.insert_open(
            start,
            &crate::model::WindowSnapshot {
                app_class: "zen".into(),
                title: String::new(),
                workspace: "1".into(),
            },
        )
        .unwrap();
        let snap = Snapshot::load_default(&db, &map(), View::All, None, now, &utc).unwrap();
        assert_eq!(snap.days.len(), 11);
        assert!(View::All.by_month() && View::Year.by_month() && !View::Month.by_month());
        assert_eq!(View::All.days(), None);
    }

    #[test]
    fn site_time_counts_only_while_the_browser_has_focus() {
        let config = DomainConfig::from_conf("browser = zen\ngithub.com github Research\n");
        let focus = |start, end, class: &str| StoredInterval {
            id: 1,
            device_id: "d".into(),
            start_ts: start,
            end_ts: end,
            app_class: class.into(),
            title: String::new(),
            workspace: "1".into(),
        };
        // github.com was the active tab for 0..100; zen was focused 10..40, the terminal
        // 40..60 (so those 20s must not count), zen again 60..70.
        let sites = vec![("github.com".to_string(), 0, 100)];
        let intervals = vec![
            focus(10, 40, "zen"),
            focus(40, 60, "wezterm"),
            focus(60, 70, "zen"),
        ];
        let spans = site_spans(&sites, &intervals, &config);
        let totals = site_totals(&spans, &config, 0, 1000);
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0].secs, 40);
        assert_eq!(totals[0].display, "github");
        assert_eq!(totals[0].category, "Research");
        // Clipping to a later window removes the earlier time.
        assert_eq!(site_totals(&spans, &config, 60, 1000)[0].secs, 10);
    }
    /// A snapshot of today (day 10) with three bursts of work for the stats tests.
    fn stats_snapshot() -> Snapshot {
        let now = 10 * 86400 + 20 * 3600;
        let day = 10 * 86400;
        let spans = vec![
            // 09:00 to 09:30, then a 2 minute pause, then 09:32 to 10:00: one stretch of 60 min.
            Span {
                start: day + 9 * 3600,
                end: day + 9 * 3600 + 1800,
                key: "wezterm".into(),
            },
            Span {
                start: day + 9 * 3600 + 1920,
                end: day + 10 * 3600,
                key: "zen".into(),
            },
            // 14:00 to 14:10 after a long break: a separate, shorter stretch.
            Span {
                start: day + 14 * 3600,
                end: day + 14 * 3600 + 600,
                key: "zen".into(),
            },
        ];
        Snapshot::build(&spans, &[], &map(), View::Today, now, &utc)
    }

    #[test]
    fn day_stats_find_the_first_last_and_longest_stretch() {
        let stats = stats_snapshot().day_stats();
        assert_eq!(stats.first, Some(9 * 3600));
        assert_eq!(stats.last, Some(14 * 3600 + 600));
        // The two-minute pause does not break the first stretch; the long break does.
        assert_eq!(stats.longest_stretch, 3600);
        assert_eq!(stats.active_hours, 2);
        // 09:00 to 10:00 minus the pause is the busiest hour (the 9 o'clock one).
        assert_eq!(stats.busiest_hour.map(|b| b.0), Some(9));
        // No history yet: nothing to compare with.
        assert_eq!(stats.vs_yesterday, None);
        assert_eq!(stats.week_average, None);
    }

    #[test]
    fn day_stats_compare_with_yesterday_and_the_week() {
        let mut snap = stats_snapshot();
        let today = snap.total;
        snap.history = vec![0, 0, 3600, 3600, 3600, 0, 1800];
        let stats = snap.day_stats();
        assert_eq!(stats.vs_yesterday, Some(today - 1800));
        // (3 x 3600 + 1800) / 7 whole seconds.
        assert_eq!(stats.week_average, Some(12600 / 7));
        // An all-quiet week has no average to show.
        snap.history = vec![0; 7];
        assert_eq!(snap.day_stats().week_average, None);
    }

    #[test]
    fn a_day_with_nothing_has_empty_stats() {
        let snap = Snapshot::build(&[], &[], &map(), View::Today, 10 * 86400 + 3600, &utc);
        let stats = snap.day_stats();
        assert_eq!(
            (stats.first, stats.last, stats.longest_stretch),
            (None, None, 0)
        );
        assert_eq!(stats.busiest_hour, None);
    }

    #[test]
    fn load_fills_the_history_and_the_devices() {
        use crate::syncdoc::DayRows;
        // The viewing computer records nothing itself; every device here is "someone else"
        // (a download may not overwrite a computer's own rows).
        let db = Db::open_in_memory("viewer").unwrap();
        let rows = |start: i64, len: i64| DayRows {
            intervals: vec![(start, start + len, "zen".into(), "1".into())],
            ..DayRows::default()
        };
        // Yesterday (day 9): an hour on mangrove. Today (day 10): ten minutes on mangrove
        // and five on the phone.
        db.replace_day("mangrove", 9, &rows(9 * 86400 + 3600, 3600))
            .unwrap();
        db.replace_day("mangrove", 10, &rows(10 * 86400 + 3600, 600))
            .unwrap();
        db.replace_day("pixel", 10, &rows(10 * 86400 + 7200, 300))
            .unwrap();
        let now = 10 * 86400 + 20 * 3600;
        let snap = Snapshot::load_default(&db, &map(), View::Today, None, now, &utc).unwrap();
        assert_eq!(snap.history.len(), 7);
        assert_eq!(snap.history.last(), Some(&3600));
        // The hour grid agrees: yesterday's hour is the one starting at 01:00.
        assert_eq!(snap.history_hours.len(), 7);
        assert_eq!(snap.history_hours[6][1], 3600);
        assert_eq!(
            snap.devices,
            vec![("mangrove".into(), 600), ("pixel".into(), 300)]
        );
        // One device alone: no breakdown, and the history is that device's too.
        let alone =
            Snapshot::load_default(&db, &map(), View::Today, Some("pixel"), now, &utc).unwrap();
        assert!(alone.devices.is_empty());
        assert_eq!(alone.history.iter().sum::<i64>(), 0);
        // Other views do not carry a history.
        let week = Snapshot::load_default(&db, &map(), View::Week, None, now, &utc).unwrap();
        assert!(week.history.is_empty());
    }

    #[test]
    fn records_find_the_best_day_week_and_streak() {
        let day = |d: i64, secs: i64| span(d * 86400 + 3600, d * 86400 + 3600 + secs, "zen");
        // Days 1..=3 busy (the third the busiest), a gap on day 4, then days 5 and 6.
        let spans = vec![
            day(1, 3600),
            day(2, 1800),
            day(3, 7200),
            day(5, 600),
            day(6, 900),
        ];
        let records = Records::from_spans(&spans, 6, &utc).unwrap();
        assert_eq!(records.best_day, (3, 7200));
        // All five busy days fit in one 7-day window, so it holds the lot.
        assert_eq!(records.best_week.1, 3600 + 1800 + 7200 + 600 + 900);
        assert_eq!(records.streak, 2);
        assert_eq!(records.active_days, 5);
        // An empty today keeps yesterday's streak alive; a quiet yesterday too would end it.
        assert_eq!(Records::from_spans(&spans, 7, &utc).unwrap().streak, 2);
        assert_eq!(Records::from_spans(&spans, 8, &utc).unwrap().streak, 0);
        assert!(Records::from_spans(&[], 6, &utc).is_none());
    }

    #[test]
    fn load_fills_the_week_extras_for_today_only() {
        use crate::syncdoc::DayRows;
        let db = Db::open_in_memory("viewer").unwrap();
        let rows = |start: i64, len: i64, class: &str| DayRows {
            intervals: vec![(start, start + len, class.into(), "1".into())],
            ..DayRows::default()
        };
        db.replace_day("other", 8, &rows(8 * 86400 + 3600, 1200, "zen"))
            .unwrap();
        db.replace_day("other", 10, &rows(10 * 86400 + 3600, 600, "wezterm"))
            .unwrap();
        let now = 10 * 86400 + 20 * 3600;
        let snap = Snapshot::load_default(&db, &map(), View::Today, None, now, &utc).unwrap();
        // Browser time in the 7 days before, and both apps in the busiest-apps list.
        assert_eq!(snap.history_categories, vec![("Browser".to_string(), 1200)]);
        assert_eq!(snap.week_apps.len(), 2);
        assert_eq!(snap.week_apps[0].secs, 1200);
        assert_eq!(snap.records.as_ref().unwrap().total, 1800);
        let week = Snapshot::load_default(&db, &map(), View::Week, None, now, &utc).unwrap();
        assert!(week.week_apps.is_empty() && week.records.is_none());
    }

    #[test]
    fn each_day_knows_what_it_was_made_of() {
        let day = 10 * 86400;
        let spans = vec![
            span(day + 3600, day + 3600 + 1200, "zen"),
            span(day + 7200, day + 7200 + 600, "wezterm"),
            span(day + 9000, day + 9000 + 300, "zen"),
        ];
        let snap = Snapshot::build(&spans, &[], &map(), View::Today, day + 20 * 3600, &utc);
        let today = snap.days.last().unwrap();
        // Browser (zen) 25 minutes, Terminal (wezterm) 10, biggest first, adding up to the total.
        assert_eq!(
            today.categories,
            vec![("Browser".to_string(), 1500), ("Terminal".to_string(), 600)]
        );
        assert_eq!(
            today.categories.iter().map(|c| c.1).sum::<i64>(),
            today.total
        );
    }

    #[test]
    fn the_comparison_period_is_as_long_as_the_part_that_has_passed() {
        // A full week that is over: the week before it.
        assert_eq!(Range::new(10, 16).comparison(20), Some(Range::new(3, 9)));
        // A week that is 3 days in: the first 3 days of the week before.
        assert_eq!(Range::new(10, 16).comparison(12), Some(Range::new(3, 5)));
        // Nothing has happened yet.
        assert_eq!(Range::new(10, 16).comparison(9), None);
    }

    #[test]
    fn load_fills_the_previous_period_for_a_week_but_not_for_today() {
        use crate::syncdoc::DayRows;
        let db = Db::open_in_memory("viewer").unwrap();
        let rows = |start: i64, len: i64, class: &str| DayRows {
            intervals: vec![(start, start + len, class.into(), "1".into())],
            ..DayRows::default()
        };
        // The week ending on day 20 is days 14..=20; the one before is 7..=13.
        db.replace_day("other", 8, &rows(8 * 86400 + 3600, 1800, "zen"))
            .unwrap();
        db.replace_day("other", 12, &rows(12 * 86400 + 3600, 600, "wezterm"))
            .unwrap();
        db.replace_day("other", 15, &rows(15 * 86400 + 3600, 3600, "zen"))
            .unwrap();
        let now = 20 * 86400 + 20 * 3600;
        let snap = Snapshot::load_default(&db, &map(), View::Week, None, now, &utc).unwrap();
        let previous = snap.previous.expect("a week has a week before it");
        assert_eq!(previous.range, Range::new(7, 13));
        assert_eq!(previous.total, 2400);
        assert_eq!(previous.active_days, 2);
        assert_eq!(previous.categories[0], ("Browser".to_string(), 1800));
        assert_eq!(snap.total, 3600);
        let today = Snapshot::load_default(&db, &map(), View::Today, None, now, &utc).unwrap();
        assert!(today.previous.is_none());
    }

    #[test]
    fn calendar_views_compare_with_the_same_days_of_the_period_before() {
        use crate::period::{day_of, Range};
        let d = |y, m, dd| day_of(chrono::NaiveDate::from_ymd_opt(y, m, dd).unwrap());
        // Monday 21 to Friday 25 December 2026, against Monday 14 to Friday 18.
        let week = Range::new(d(2026, 12, 21), d(2026, 12, 25));
        assert_eq!(
            comparison_for(View::CalWeek, week, d(2026, 12, 25)),
            Some(Range::new(d(2026, 12, 14), d(2026, 12, 18)))
        );
        // 1 October to 25 December is 86 days into Q4; the same 86 days of Q3 start 1 July.
        let q4 = Range::new(d(2026, 10, 1), d(2026, 12, 31));
        let prev = comparison_for(View::Quarter, q4, d(2026, 12, 25)).unwrap();
        assert_eq!(prev.first, d(2026, 7, 1));
        assert_eq!(prev.last, d(2026, 7, 1) + 85);
        // Q1 looks back to Q4 of the year before.
        let q1 = Range::new(d(2026, 1, 1), d(2026, 3, 31));
        let prev = comparison_for(View::Quarter, q1, d(2026, 2, 1)).unwrap();
        assert_eq!(prev.first, d(2025, 10, 1));
        assert_eq!(comparison_for(View::All, q1, d(2026, 2, 1)), None);
    }
}
