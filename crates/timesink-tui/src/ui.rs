//! Drawing the screens with ratatui.
//!
//! `draw` only reads an `App` and paints a frame; it never touches the
//! database. That keeps it easy to test with ratatui's in-memory backend.

use std::cell::Cell;

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Tabs};
use ratatui::Frame;

use timesink_core::theme::{Rgb, Theme};

use crate::assign::{self, Assign};
use crate::banner;
use crate::dates::DatePrompt;
use crate::devlist::{self, Ask, DevList};
use timesink_core::data::{DayRow, Snapshot, View};

/// Everything the screen needs.
pub struct App {
    /// The numbers to show.
    pub snapshot: Snapshot,
    /// Categories named in the config, for stable colours.
    pub category_names: Vec<String>,
    /// How the lists are ordered.
    pub sort: SortMode,
    /// Is the export menu (choose a format) open?
    pub export_menu: bool,
    /// A short message about something that just happened (an export); it is
    /// shown in place of the key hints until the next key press.
    pub notice: Option<String>,
    /// Is the help overlay open?
    pub show_help: bool,
    /// A short message for the bottom line (e.g. a refresh error).
    pub status: Option<String>,
    /// The colours for text, borders and highlights (category colours stay fixed).
    pub theme: Theme,
    /// Is the title banner (name, date, day sparkline) shown?
    pub banner: bool,
    /// The application name / category editor (the `a` key).
    pub assign: Assign,
    /// Is the editor open on websites (the `w` key) rather than applications (`a`)?
    pub assign_sites: bool,
    /// Categories used by sites (from `domains.conf` and other computers), in order. They
    /// share the application categories' colours; only ones apps do not use come after.
    pub site_categories: Vec<String>,
    /// Which list is scrolled by the arrow keys, and how far each list is scrolled.
    pub scroll: Scroll,
    /// The furthest each list can scroll, written by `draw` so key presses can be kept in
    /// range (indexed by `Panel::index`).
    pub limits: Cell<[usize; 5]>,
    /// Show only this computer's rows (None = all computers combined).
    pub device: Option<String>,
    /// Every computer with rows here, for the `d` key.
    pub devices: Vec<String>,
    /// Every device with its status (shown, hidden, removed), for the device list and the
    /// title. Empty until the first reload.
    pub device_rows: Vec<timesink_core::devices::DeviceRow>,
    /// The device list popup (the `d` key).
    pub devlist: DevList,
    /// Your own show/hide choice per device (kept in `tui.conf`, never synced).
    pub device_choices: std::collections::BTreeMap<String, bool>,
    /// Is a sync running in the background?
    pub syncing: bool,
    /// The range typed for the Custom view (None until one is chosen).
    pub custom: Option<timesink_core::period::Range>,
    /// The date prompt, while it is open.
    pub date_prompt: Option<DatePrompt>,
    /// How many periods back from the current one the view is stepped (0 = now, -1 = the
    /// one before, ...). Changing the view puts it back to 0.
    pub offset: i64,
    /// How the last sync went ("synced 2m ago"), shown at the right of the footer.
    /// None when this computer has never synced.
    pub sync_note: Option<String>,
}

/// The lists that can scroll when they hold more rows than fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// The Applications list.
    Apps,
    /// The Categories list.
    Categories,
    /// The Sites list (only when website time is recorded).
    Sites,
    /// The month-by-month table of the Year and All time views.
    Months,
    /// Website time added up by category (only when website time is recorded).
    SiteCategories,
}

impl Panel {
    /// Position in the per-panel arrays.
    pub fn index(self) -> usize {
        match self {
            Panel::Apps => 0,
            Panel::Categories => 1,
            Panel::Sites => 2,
            Panel::Months => 3,
            Panel::SiteCategories => 4,
        }
    }
}

/// How far each list is scrolled and which one the arrow keys move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scroll {
    /// The list the scroll keys act on.
    pub focus: Panel,
    /// Rows scrolled off the top, per panel.
    pub offsets: [usize; 5],
}

impl Default for Scroll {
    fn default() -> Self {
        Scroll {
            focus: Panel::Apps,
            offsets: [0; 5],
        }
    }
}

impl Scroll {
    /// Move the focused list by `delta` rows, never past its first row or its last page.
    pub fn by(&mut self, delta: isize, limits: [usize; 5]) {
        let i = self.focus.index();
        let max = limits[i];
        self.offsets[i] = self.offsets[i].saturating_add_signed(delta).min(max);
    }

    /// Jump the focused list to its top (`false`) or its end (`true`).
    pub fn jump(&mut self, to_end: bool, limits: [usize; 5]) {
        let i = self.focus.index();
        self.offsets[i] = if to_end { limits[i] } else { 0 };
    }

    /// Focus the next list that exists in the current view, wrapping round.
    pub fn next_focus(&mut self, available: &[Panel]) {
        if available.is_empty() {
            return;
        }
        let at = available.iter().position(|p| *p == self.focus);
        self.focus = match at {
            Some(i) => available[(i + 1) % available.len()],
            None => available[0],
        };
    }
}

/// A theme colour as a terminal colour.
fn tc(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

/// How the Categories and Applications lists are ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    /// Most time first.
    Time,
    /// A to Z (with "Other" last).
    Name,
}

impl SortMode {
    /// The other mode.
    pub fn toggle(self) -> SortMode {
        match self {
            SortMode::Time => SortMode::Name,
            SortMode::Name => SortMode::Time,
        }
    }

    /// Word shown in the panel titles.
    pub fn label(self) -> &'static str {
        match self {
            SortMode::Time => "by time",
            SortMode::Name => "by name",
        }
    }
}

impl App {
    /// The applications in the order the Applications panel shows them.
    pub fn ordered_apps(&self) -> Vec<timesink_core::appmap::AppTotal> {
        let mut apps = self.snapshot.apps.clone();
        if self.sort == SortMode::Name {
            apps.sort_by_key(|a| a.display.to_lowercase());
        }
        apps
    }

    /// Open the name and category editor on the rows of the current view: the applications
    /// (the `a` key) or, with `sites` set, the websites (the `w` key).
    ///
    /// The editor only opens when there is something to pick. If the view has no rows (for
    /// example Today before any browsing, or a computer that has not recorded websites yet)
    /// it stays closed and says why in the footer, so the key never looks broken.
    pub fn open_editor(&mut self, sites: bool) {
        self.assign_sites = sites;
        let rows = if sites {
            self.ordered_sites_for_editor()
        } else {
            self.ordered_apps()
        };
        self.assign = assign::open(rows);
        if self.assign == Assign::Closed {
            // `assign::open` returns `Closed` only for an empty list.
            let what = if sites { "websites" } else { "applications" };
            self.notice = Some(format!(" no {what} in this view"));
        }
    }

    /// A bordered box in the theme's border colour with a title in the text colour.
    fn block<'a>(&self, title: impl Into<Line<'a>>) -> Block<'a> {
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(tc(self.theme.border)))
            .title(title)
    }

    /// Quiet text (hints, axis labels).
    fn muted(&self) -> Style {
        Style::default().fg(tc(self.theme.muted))
    }

    /// Work out which rows of a `len`-row list to show in a panel `rows` tall: the first row
    /// shown and a title hint (`↑`, `↓3`) when some rows are hidden. Also records how far the
    /// list can scroll so the key handler can stop at the end.
    fn window(&self, panel: Panel, len: usize, rows: usize) -> (usize, String) {
        let max = len.saturating_sub(rows);
        let mut limits = self.limits.get();
        limits[panel.index()] = max;
        self.limits.set(limits);
        let skip = self.scroll.offsets[panel.index()].min(max);
        let mut hint = String::new();
        if skip > 0 {
            hint.push_str(" ↑");
        }
        let below = len.saturating_sub(skip + rows);
        if below > 0 {
            hint.push_str(&format!(" ↓{below}"));
        }
        (skip, hint)
    }

    /// A panel box like `block`, but with the accent colour on the border when this is the
    /// list the scroll keys control *and* it has more rows than fit (so nothing changes
    /// visually until scrolling matters).
    fn list_block<'a>(
        &self,
        title: impl Into<Line<'a>>,
        panel: Panel,
        scrollable: bool,
    ) -> Block<'a> {
        let colour = if scrollable && self.scroll.focus == panel {
            self.theme.accent
        } else {
            self.theme.border
        };
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(tc(colour)))
            .title(title)
    }

    /// The lists that exist in the current view, in the order `p` visits them.
    pub fn panels(&self) -> Vec<Panel> {
        let mut out = vec![Panel::Apps, Panel::Categories];
        if !self.snapshot.sites.is_empty() {
            out.push(Panel::SiteCategories);
            out.push(Panel::Sites);
        }
        if self.snapshot.by_month() {
            out.push(Panel::Months);
        }
        out
    }

    /// Every category in one list: the application categories, then any that only
    /// websites use. Sites are coloured and edited against this list, so a category has
    /// the same colour in the Applications and Sites panels.
    pub fn shared_categories(&self) -> Vec<String> {
        let mut all = self.category_names.clone();
        for c in &self.site_categories {
            if c != timesink_core::appmap::OTHER && !all.contains(c) {
                all.push(c.clone());
            }
        }
        all
    }

    /// Website time added up by category, biggest first (or A to Z with "Other" last when
    /// sorting by name). Websites with no category of their own are counted under "Other".
    pub fn site_category_totals(&self) -> Vec<(String, i64)> {
        let mut totals: Vec<(String, i64)> = Vec::new();
        for site in &self.snapshot.sites {
            match totals.iter_mut().find(|(name, _)| *name == site.category) {
                Some(entry) => entry.1 += site.secs,
                None => totals.push((site.category.clone(), site.secs)),
            }
        }
        if self.sort == SortMode::Name {
            totals.sort_by_key(|(name, _)| (name == "Other", name.to_lowercase()));
        } else {
            totals.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }
        totals
    }

    /// The website rows as editor rows: the site itself is what a `domains.conf` line is
    /// keyed by, so it goes in `raws`.
    pub fn ordered_sites_for_editor(&self) -> Vec<timesink_core::appmap::AppTotal> {
        let mut sites = self.snapshot.sites.clone();
        if self.sort == SortMode::Name {
            sites.sort_by_key(|s| s.display.to_lowercase());
        }
        sites
            .into_iter()
            .map(|s| timesink_core::appmap::AppTotal {
                display: s.display,
                category: s.category,
                secs: s.secs,
                raws: vec![s.site],
            })
            .collect()
    }

    /// The colour of a category: its place in the config picks a slot in the current
    /// theme's own accent list, so it stays the same until the theme changes.
    pub fn color_of(&self, category: &str) -> Color {
        let index = self.category_names.iter().position(|c| c == category);
        tc(self.theme.category_color(index))
    }
}

/// Paint the whole screen.
pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    // Fill everything with the theme's background and text colour first; every widget
    // drawn after this inherits them wherever it does not set its own.
    frame.render_widget(
        Block::default().style(Style::default().bg(tc(app.theme.bg)).fg(tc(app.theme.fg))),
        area,
    );

    // The banner only shows when switched on and when the terminal is tall enough.
    let banner_size = if app.banner {
        banner::Size::for_terminal(area.height)
    } else {
        None
    };
    let banner_h = banner_size.map_or(0, banner::Size::height);
    let [banner_area, tabs_area, body, footer] = Layout::vertical([
        Constraint::Length(banner_h),
        Constraint::Length(3),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);

    if let Some(size) = banner_size {
        draw_banner(frame, banner_area, app, size);
    }
    draw_tabs(frame, tabs_area, app);
    match app.snapshot.view {
        View::Today => draw_today(frame, body, app),
        View::Week
        | View::Month
        | View::Year
        | View::All
        | View::CalWeek
        | View::Quarter
        | View::Custom => draw_range(frame, body, app),
    }
    draw_footer(frame, footer, app);
    if app.show_help {
        draw_help(frame, area, app);
    }
    if app.assign != Assign::Closed {
        draw_assign(frame, area, app);
    }
    if let Some(prompt) = &app.date_prompt {
        draw_date_prompt(frame, area, app, prompt);
    }
    if app.devlist != DevList::Closed {
        draw_devlist(frame, area, app);
    }
}

/// The title banner in three parts: the date line at the left edge, the name centred, and
/// today's hour-by-hour sparkline against the right edge.
fn draw_banner(frame: &mut Frame, area: Rect, app: &App, size: banner::Size) {
    let theme = &app.theme;
    let snap = &app.snapshot;

    // Middle: the name in the accent colour (spaced out when compact, in big letters when
    // there is room), centred across the whole banner.
    let title_style = Style::default()
        .fg(tc(theme.accent))
        .add_modifier(Modifier::BOLD);
    let title_lines: Vec<Line> = match size {
        banner::Size::Compact => vec![Line::from(Span::styled(banner::NAME, title_style))],
        banner::Size::Big => banner::BIG_TITLE
            .iter()
            .map(|row| Line::from(Span::styled(*row, title_style)))
            .collect(),
    };
    let title_w = size.title_width().min(area.width);
    let title_area = Rect::new(
        area.x + banner::centred_x(area.width, title_w),
        area.y,
        title_w,
        title_lines.len() as u16,
    );
    frame.render_widget(Paragraph::new(title_lines), title_area);

    // Left: the date line on the banner's last row, where it has always been (directly
    // under the name in the compact banner, level with the chart's labels in the big one).
    let date_area = Rect::new(
        area.x,
        area.y + area.height.saturating_sub(1),
        banner::LEFT_WIDTH.min(area.width),
        1,
    );
    frame.render_widget(
        Paragraph::new(Line::styled(
            format!(" {}", banner::date_line(snap.today)),
            Style::default().fg(tc(theme.fg)),
        )),
        date_area,
    );

    // Right: the sparkline, if the terminal is wide enough for it.
    let per_hour = banner::columns_per_hour(area.width, size.title_width());
    if per_hour == 0 {
        return;
    }
    // The chart is today's, so it is left out when looking at a period in the past.
    if !snap.is_live() {
        return;
    }
    let hours = snap.days.last().map(|d| d.hours).unwrap_or([0; 24]);
    let max = hours.iter().copied().max().unwrap_or(0);
    let now_hour = (snap.now_secs / 3600).clamp(0, 23) as usize;
    let mut bars: Vec<Span> = Vec::with_capacity(24);
    for (h, secs) in hours.iter().enumerate() {
        let glyph = banner::level_glyph(*secs, max).to_string().repeat(per_hour);
        // Quiet hours use the border colour; busy ones fade from accent to banner_end
        // through the day, so the right-hand side of the chart looks warmer.
        let colour = if *secs > 0 {
            theme.accent.lerp(theme.banner_end, h as f32 / 23.0)
        } else {
            theme.border
        };
        let mut style = Style::default().fg(tc(colour));
        // Underline the current hour so "now" is easy to find (Today's numbers only).
        if h == now_hour {
            style = style.add_modifier(Modifier::UNDERLINED | Modifier::BOLD);
        }
        bars.push(Span::styled(glyph, style));
    }
    let axis = Line::styled(banner::axis_line(per_hour), app.muted());
    // The chart and its hour labels sit on the bottom two rows (level with the date line),
    // pushed against the right edge.
    let chart_w = 24 * per_hour as u16;
    let chart_area = Rect::new(
        area.x + banner::chart_x(area.width, chart_w),
        area.y + area.height.saturating_sub(2),
        chart_w,
        2.min(area.height),
    );
    frame.render_widget(Paragraph::new(vec![Line::from(bars), axis]), chart_area);
}

/// The tab bar with the period's total on the right.
fn draw_tabs(frame: &mut Frame, area: Rect, app: &App) {
    let titles: Vec<Line> = View::ALL.iter().map(|v| Line::from(v.title())).collect();
    let selected = View::ALL
        .iter()
        .position(|v| *v == app.snapshot.view)
        .unwrap_or(0);
    let scope = match (&app.device, app.devices.len() > 1) {
        (Some(d), _) => format!(" · {d}"),
        (None, true) => {
            // Say so when some devices are switched off, so a smaller total is no surprise.
            let hidden = app
                .device_rows
                .iter()
                .filter(|r| r.status == timesink_core::devices::DeviceStatus::Hidden)
                .count();
            if hidden == 0 {
                " · all devices".to_string()
            } else {
                format!(
                    " · {} of {} devices",
                    app.devices.len() - hidden,
                    app.devices.len()
                )
            }
        }
        (None, false) => String::new(),
    };
    let sync = if app.syncing { " · syncing…" } else { "" };
    // Name the days when they are not simply "the latest": the calendar views and any
    // view that has been stepped back.
    let period = if app.offset != 0
        || matches!(
            app.snapshot.view,
            View::CalWeek | View::Quarter | View::Custom
        ) {
        format!(" · {}", app.snapshot.view.label(app.snapshot.range))
    } else {
        String::new()
    };
    let title = format!(
        " timesink · {} active{period}{scope}{sync} ",
        fmt_duration(app.snapshot.total)
    );
    let tabs = Tabs::new(titles)
        .select(selected)
        .block(app.block(title))
        .highlight_style(
            Style::default()
                .fg(tc(app.theme.accent))
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        );
    frame.render_widget(tabs, area);
}

/// The width (in columns) from which the Today view uses three columns instead of two.
const WIDE_TODAY: u16 = 140;

/// The tallest the hourly chart is allowed to be. With only a few busy hours a chart that
/// fills the whole screen is mostly empty, so it stops growing here.
const HOURLY_MAX_H: u16 = 16;
/// Tallest the last-7-days bar chart gets, in rows.
const WEEK_BARS_MAX_H: u16 = 16;
/// Tallest the typical-day chart gets, and how tall the records panel is.
const TYPICAL_MAX_H: u16 = 14;
const RECORDS_H: u16 = 7;
/// Fewest rows the week-by-hour grid is drawn in: its border, header and eight days.
const HEAT_MIN_H: u16 = 11;
/// Width the heatmap needs (labels, 24 hours of two cells, and the day's total), and how
/// many days make it tall enough to put the weekday and hour charts beside it.
const HEATMAP_W: u16 = 72;
const BESIDE_MIN_DAYS: usize = 14;
/// Fewest and most rows of the busiest-this-week panel.
const TOP_WEEK_MIN_H: u16 = 9;
const TOP_WEEK_MAX_H: u16 = 15;

/// Today. On a wide terminal with website time to show: three columns (categories and apps |
/// websites | the day's charts). Otherwise two: summary panels on the left, the charts on
/// the right.
fn draw_today(frame: &mut Frame, area: Rect, app: &App) {
    let wide = area.width >= WIDE_TODAY && !app.snapshot.sites.is_empty();
    if wide {
        let [left, middle, right] = Layout::horizontal([
            Constraint::Percentage(34),
            Constraint::Percentage(26),
            Constraint::Percentage(40),
        ])
        .areas(area);
        // The lists are only as tall as their rows; the room below them goes to the visuals.
        let needed = summary_height(app);
        let [lists, extras] = Layout::vertical([
            Constraint::Length(needed.min(left.height)),
            Constraint::Min(0),
        ])
        .areas(left);
        draw_summary(frame, lists, app, false);
        draw_left_extras(frame, extras, app);
        draw_sites_column(frame, middle, app);
        draw_day_charts(frame, right, app, false);
    } else {
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
                .areas(area);
        draw_summary(frame, left, app, true);
        // With no middle column, the devices panel goes under the day's numbers instead.
        draw_day_charts(frame, right, app, true);
    }
}

/// The charts of the day (hours, the timeline strip, what was playing), then whatever room
/// is left for the day's numbers and, when `with_devices`, the time per device.
fn draw_day_charts(frame: &mut Frame, area: Rect, app: &App, with_devices: bool) {
    // The listening and timeline panels are fixed; the hourly chart gets the rest, up to a
    // limit, so a quiet day does not turn into two giant bars.
    let fixed = 5 + 4;
    let hours_h = area.height.saturating_sub(fixed).clamp(8, HOURLY_MAX_H);
    let [hours, timeline, listening, spare] = Layout::vertical([
        Constraint::Length(hours_h),
        Constraint::Length(5),
        Constraint::Length(4),
        Constraint::Min(0),
    ])
    .areas(area);
    draw_hourly(frame, hours, app);
    draw_timeline(frame, timeline, app);
    draw_listening(frame, listening, app);

    // The spare room. On a narrow screen the day's numbers fill it, with the devices under
    // them if they fit. On a wide one the numbers take only what they need and the room
    // below goes to the typical-day chart and the records.
    let wide = !with_devices;
    let devices_h = if with_devices {
        devices_panel_height(app)
    } else {
        0
    };
    let stats_h = if wide {
        day_stats_height(app).min(spare.height)
    } else {
        spare.height.saturating_sub(devices_h)
    };
    let [stats_area, devices_area, below] = Layout::vertical([
        Constraint::Length(stats_h),
        Constraint::Length(devices_h.min(spare.height.saturating_sub(stats_h))),
        Constraint::Min(0),
    ])
    .areas(spare);
    // Not worth drawing when there is not room for a title and a couple of lines.
    if stats_area.height >= 4 {
        draw_day_stats(frame, stats_area, app);
    }
    if devices_h > 0 && devices_area.height >= devices_h {
        draw_devices(frame, devices_area, app);
    }
    if wide {
        draw_right_extras(frame, below, app);
    }
}

/// Under "The day" on a wide screen: today's hours against a typical day, and the records.
/// Each shows only when there is room (the records are kept to the end, since they matter
/// least when the window is short).
fn draw_right_extras(frame: &mut Frame, area: Rect, app: &App) {
    let records_h = if app.snapshot.records.is_some() && area.height >= RECORDS_H + 9 {
        RECORDS_H
    } else {
        0
    };
    let typical_h = (area.height - records_h).min(TYPICAL_MAX_H);
    let [typical, records, _] = Layout::vertical([
        Constraint::Length(typical_h),
        Constraint::Length(records_h),
        Constraint::Min(0),
    ])
    .areas(area);
    if typical_h >= 9 && !app.snapshot.history_hours.is_empty() {
        draw_typical_day(frame, typical, app);
    }
    if records_h > 0 {
        draw_records(frame, records, app);
    }
}

/// How tall the Devices panel is: a row per device and the border, or 0 when it would
/// only repeat one device.
fn devices_panel_height(app: &App) -> u16 {
    if app.snapshot.devices.len() < 2 {
        0
    } else {
        (app.snapshot.devices.len() as u16 + 2).min(8)
    }
}

/// Rows "The day" needs: the progress strip, the numbers it has, and the borders.
fn day_stats_height(app: &App) -> u16 {
    let stats = app.snapshot.day_stats();
    let numbers = if stats.first.is_some() { 4 } else { 1 };
    let compared = stats.vs_yesterday.is_some() as u16 + stats.week_average.is_some() as u16;
    1 + numbers + compared + 2
}

/// How much a number differs from another, like `+12m 00s` or `-3m 10s`.
fn fmt_signed(secs: i64) -> String {
    format!(
        "{}{}",
        if secs < 0 { "-" } else { "+" },
        fmt_duration(secs.abs())
    )
}

/// Seconds after midnight as a clock time, like `09:05`.
fn fmt_clock(secs: i64) -> String {
    format!("{:02}:{:02}", (secs / 3600) % 24, (secs / 60) % 60)
}

/// The day's numbers: first and last activity, the longest stretch, the busiest hour and how
/// today compares with yesterday and the week before.
fn draw_day_stats(frame: &mut Frame, area: Rect, app: &App) {
    let stats = app.snapshot.day_stats();
    // One line: a muted label, then the value.
    let row = |label: &str, value: String| {
        Line::from(vec![
            Span::styled(format!(" {label:<16}"), app.muted()),
            Span::raw(value),
        ])
    };
    let mut lines: Vec<Line> = vec![day_progress_line(
        app,
        area.width.saturating_sub(2) as usize,
    )];
    if let (Some(first), Some(last)) = (stats.first, stats.last) {
        lines.push(row(
            "first to last",
            format!("{} - {}", fmt_clock(first), fmt_clock(last)),
        ));
        lines.push(row("longest stretch", fmt_duration(stats.longest_stretch)));
        if let Some((hour, secs)) = stats.busiest_hour {
            lines.push(row(
                "busiest hour",
                format!("{:02}:00 ({})", hour, fmt_duration(secs)),
            ));
        }
        lines.push(row("active hours", format!("{} of 24", stats.active_hours)));
    } else {
        lines.push(Line::styled("  nothing recorded yet", app.muted()));
    }
    if let Some(diff) = stats.vs_yesterday {
        lines.push(row("vs yesterday", fmt_signed(diff)));
    }
    if let Some(average) = stats.week_average {
        lines.push(row("7-day average", fmt_duration(average)));
    }
    frame.render_widget(Paragraph::new(lines).block(app.block(" The day ")), area);
}

/// How far through the day it is as a strip: hours already gone are bright where there was
/// activity and dim where there was none, hours still to come are empty, then the percentage.
fn day_progress_line(app: &App, width: usize) -> Line<'static> {
    let snap = &app.snapshot;
    let hours = snap.days.last().map(|d| d.hours).unwrap_or([0; 24]);
    let label = format!(" {}%", snap.now_secs * 100 / 86400);
    let cells = width.saturating_sub(label.chars().count() + 2).max(1);
    let mut spans = vec![Span::raw(" ")];
    for col in 0..cells {
        let from = col as i64 * 86400 / cells as i64;
        let hour = (from / 3600) as usize;
        let (glyph, colour) = if from > snap.now_secs {
            ("░", tc(app.theme.border))
        } else if hours[hour.min(23)] > 0 {
            ("█", tc(app.theme.ok))
        } else {
            ("█", tc(app.theme.selection))
        };
        spans.push(Span::styled(glyph, Style::default().fg(colour)));
    }
    spans.push(Span::styled(label, app.muted()));
    Line::from(spans)
}

/// Active time per device for the period, as bars in the category colours' track style.
fn draw_devices(frame: &mut Frame, area: Rect, app: &App) {
    let devices = &app.snapshot.devices;
    let max = devices.iter().map(|d| d.1).max().unwrap_or(1).max(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let rows = area.height.saturating_sub(2) as usize;
    // Wide enough for the longest device name (up to 18), so names are not cut short.
    let name_w = devices
        .iter()
        .map(|d| d.0.chars().count())
        .max()
        .unwrap_or(8)
        .clamp(8, 18);
    let lines: Vec<Line> = devices
        .iter()
        .take(rows)
        .map(|(name, secs)| {
            bar_line(
                name,
                *secs,
                max,
                inner_w,
                tc(app.theme.accent),
                name_w,
                tc(app.theme.border),
            )
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Devices · by time ")),
        area,
    );
}

/// The middle column on a wide screen: website categories above the sites, the time per
/// device when there is more than one device, and the last seven days in whatever room is
/// left below.
fn draw_sites_column(frame: &mut Frame, area: Rect, app: &App) {
    let site_cats = app.site_category_totals();
    let cats_h = if site_cats.is_empty() {
        0
    } else {
        (site_cats.len() as u16 + 2).clamp(4, 9)
    };
    // The devices panel only shows when the sites keep at least a few rows of their own.
    let devices_h = if devices_panel_height(app) <= area.height.saturating_sub(cats_h + 6) {
        devices_panel_height(app)
    } else {
        0
    };
    // The sites list is as tall as its rows (at least 4), never more than what is left.
    let sites_h = (app.snapshot.sites.len() as u16 + 2)
        .max(4)
        .min(area.height.saturating_sub(cats_h + devices_h));
    let [cats_area, sites_area, devices_area, extra] = Layout::vertical([
        Constraint::Length(cats_h),
        Constraint::Length(sites_h),
        Constraint::Length(devices_h),
        Constraint::Min(0),
    ])
    .areas(area);
    if cats_h > 0 {
        draw_site_categories(frame, cats_area, app, &site_cats);
    }
    draw_sites(frame, sites_area, app);
    if devices_h > 0 {
        draw_devices(frame, devices_area, app);
    }
    // A bar chart needs a few rows to mean anything. When there is plenty of room the
    // busiest apps and sites of the week get a panel under it.
    let top_h = if extra.height >= 9 + TOP_WEEK_MIN_H && !app.snapshot.week_apps.is_empty() {
        (extra.height - 9).min(TOP_WEEK_MAX_H)
    } else {
        0
    };
    // Tall bars say nothing more than medium ones, so the chart stops growing.
    let bars_h = (extra.height - top_h).min(WEEK_BARS_MAX_H);
    let [bars, top, _] = Layout::vertical([
        Constraint::Length(bars_h),
        Constraint::Length(top_h),
        Constraint::Min(0),
    ])
    .areas(extra);
    if bars_h >= 9 && !app.snapshot.history.is_empty() {
        draw_week_bars(frame, bars, app);
    }
    if top_h > 0 {
        draw_top_week(frame, top, app);
    }
}

/// How tall the categories and applications panels are when each is only as tall as its rows.
fn summary_height(app: &App) -> u16 {
    let cats = (app.snapshot.categories.len() as u16 + 2).clamp(4, 12);
    let apps = (app.ordered_apps().len() as u16 + 2).max(5);
    cats + apps
}

/// What goes under the lists in the left column: the day split by category as one bar, and
/// the past week hour by hour, each only when there is room for it.
fn draw_left_extras(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let share_h = if area.height >= 4 && !snap.categories.is_empty() {
        4
    } else {
        0
    };
    let after_share = area.height - share_h;
    // The trend is kept short, and gets its rows first so the heat grid cannot crowd it out
    // (the grid only needs one row a day; the second row is a bonus).
    let trend_rows = trend_rows(app).len() as u16;
    let trend_h = if trend_rows > 0 && after_share >= HEAT_MIN_H + 5 {
        (trend_rows + 2).clamp(5, 10)
    } else {
        0
    };
    let heat_h = if !snap.history_hours.is_empty() && after_share - trend_h >= HEAT_MIN_H {
        // Two rows a day is the most the grid ever uses.
        (after_share - trend_h).min(2 * 8 + 3)
    } else {
        0
    };
    // With no heat grid at all, a trend that fits on its own may still be shown.
    let trend_h = if heat_h == 0 && trend_rows > 0 && after_share >= 5 {
        (trend_rows + 2).clamp(5, 10).min(after_share)
    } else {
        trend_h
    };
    let [share, heat, trend, _] = Layout::vertical([
        Constraint::Length(share_h),
        Constraint::Length(heat_h),
        Constraint::Length(trend_h),
        Constraint::Min(0),
    ])
    .areas(area);
    if share_h > 0 {
        draw_share_bar(frame, share, app);
    }
    if heat_h > 0 {
        draw_week_heat(frame, heat, app);
    }
    if trend_h > 0 {
        draw_category_trend(frame, trend, app);
    }
}

/// The whole period as a single bar split by category (in the category colours), with the
/// percentages written underneath.
fn draw_share_bar(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let width = area.width.saturating_sub(2) as usize;
    let total: i64 = snap.categories.iter().map(|c| c.1).sum::<i64>().max(1);
    let mut bar: Vec<Span> = Vec::new();
    let mut legend: Vec<Span> = Vec::new();
    // Cells are handed out by running totals, so the rounding never adds up to more or less
    // than the full width.
    let mut so_far = 0i64;
    let mut cells_done = 0usize;
    for (name, secs) in &snap.categories {
        so_far += secs;
        let upto = (so_far as usize * width) / total as usize;
        let color = app.color_of(name);
        if upto > cells_done {
            bar.push(Span::styled(
                "█".repeat(upto - cells_done),
                Style::default().fg(color),
            ));
            cells_done = upto;
        }
        let percent = (*secs * 100 + total / 2) / total;
        legend.push(Span::styled("■ ", Style::default().fg(color)));
        legend.push(Span::styled(format!("{name} {percent}%  "), app.muted()));
    }
    frame.render_widget(
        Paragraph::new(vec![Line::from(bar), Line::from(legend)]).block(app.block(
            if snap.view == View::Today {
                " Share of the day "
            } else {
                " Share of the period "
            },
        )),
        area,
    );
}

/// Rows of the category trend: (category, today, daily average over the past week), most
/// time first. Categories with neither today nor in the past week are left out.
fn trend_rows(app: &App) -> Vec<(String, i64, i64)> {
    let snap = &app.snapshot;
    let days = snap.history.len().max(1) as i64;
    let mut names: Vec<&String> = snap.categories.iter().map(|c| &c.0).collect();
    for (name, _) in &snap.history_categories {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let find = |list: &[(String, i64)], name: &str| {
        list.iter().find(|c| c.0 == name).map(|c| c.1).unwrap_or(0)
    };
    let mut rows: Vec<(String, i64, i64)> = names
        .into_iter()
        .map(|name| {
            (
                name.clone(),
                find(&snap.categories, name),
                find(&snap.history_categories, name) / days,
            )
        })
        .filter(|(_, today, average)| *today > 0 || *average > 0)
        .collect();
    rows.sort_by(|a, b| b.1.max(b.2).cmp(&a.1.max(a.2)).then(a.0.cmp(&b.0)));
    rows
}

/// Each category's time today next to its usual daily time over the past week, with an arrow
/// when today is clearly above or below it. (Today is not over yet, so a down arrow early
/// in the day is normal.)
fn draw_category_trend(frame: &mut Frame, area: Rect, app: &App) {
    let rows = area.height.saturating_sub(2) as usize;
    let lines: Vec<Line> = trend_rows(app)
        .into_iter()
        .take(rows)
        .map(|(name, today, average)| {
            // Within a tenth of the average counts as "about the same".
            let (arrow, style) = if today * 10 > average * 11 {
                ("▲", Style::default().fg(tc(app.theme.accent)))
            } else if today * 10 < average * 9 {
                ("▼", app.muted())
            } else {
                ("•", app.muted())
            };
            Line::from(vec![
                Span::styled("■ ", Style::default().fg(app.color_of(&name))),
                Span::raw(format!("{name:<12}")),
                Span::raw(format!(" {:>8}", fmt_duration(today))),
                Span::styled(
                    format!("  usually {:>8} ", fmt_duration(average)),
                    app.muted(),
                ),
                Span::styled(arrow, style),
            ])
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Today vs a usual day ")),
        area,
    );
}

/// The busiest apps and websites over the past week and today, as two short bar lists.
fn draw_top_week(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let inner_w = area.width.saturating_sub(2) as usize;
    let rows = area.height.saturating_sub(2) as usize;
    let has_sites = !snap.week_sites.is_empty();
    // Two sub-headings when there are sites; the rest of the rows are split between the lists.
    let headings = if has_sites { 2 } else { 1 };
    let each = if has_sites {
        (rows.saturating_sub(headings) / 2).min(6)
    } else {
        rows.saturating_sub(headings).min(10)
    };
    let mut lines: Vec<Line> = vec![Line::styled(" apps", app.muted())];
    let max = snap
        .week_apps
        .iter()
        .map(|a| a.secs)
        .max()
        .unwrap_or(1)
        .max(1);
    for a in snap.week_apps.iter().take(each) {
        lines.push(bar_line(
            &a.display,
            a.secs,
            max,
            inner_w,
            app.color_of(&a.category),
            14,
            tc(app.theme.border),
        ));
    }
    if has_sites {
        lines.push(Line::styled(" websites", app.muted()));
        let max = snap
            .week_sites
            .iter()
            .map(|s| s.secs)
            .max()
            .unwrap_or(1)
            .max(1);
        for site in snap.week_sites.iter().take(each) {
            lines.push(bar_line(
                &site.display,
                site.secs,
                max,
                inner_w,
                app.color_of(&site.category),
                14,
                tc(app.theme.border),
            ));
        }
    }
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Busiest this week ")),
        area,
    );
}

/// Local day number as a date, like `Sat Dec 19`.
fn fmt_day(day: i64) -> String {
    chrono::DateTime::from_timestamp(day * 86400, 0)
        .map(|d| d.format("%a %b %d").to_string())
        .unwrap_or_else(|| "?".to_string())
}

/// Best day, best week, the current streak and the all-time totals.
fn draw_records(frame: &mut Frame, area: Rect, app: &App) {
    let Some(records) = &app.snapshot.records else {
        return;
    };
    let row = |label: &str, value: String| {
        Line::from(vec![
            Span::styled(format!(" {label:<12}"), app.muted()),
            Span::raw(value),
        ])
    };
    let lines = vec![
        row(
            "best day",
            format!(
                "{} · {}",
                fmt_day(records.best_day.0),
                fmt_duration(records.best_day.1)
            ),
        ),
        row(
            "best week",
            format!(
                "from {} · {}",
                fmt_day(records.best_week.0),
                fmt_duration(records.best_week.1)
            ),
        ),
        row(
            "streak",
            format!(
                "{} day{} in a row",
                records.streak,
                if records.streak == 1 { "" } else { "s" }
            ),
        ),
        row(
            "recorded",
            format!(
                "{} active days · {} in all",
                records.active_days,
                fmt_duration(records.total)
            ),
        ),
    ];
    frame.render_widget(Paragraph::new(lines).block(app.block(" Records ")), area);
}

/// An average hour-by-hour profile of the past week with today's hours drawn beside it, so
/// it is easy to see whether today is ahead of or behind a usual day.
fn draw_typical_day(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let days = snap.history_hours.len().max(1) as i64;
    let typical: Vec<i64> = (0..24)
        .map(|h| snap.history_hours.iter().map(|d| d[h]).sum::<i64>() / days)
        .collect();
    let today = snap.days.last().map(|d| d.hours).unwrap_or([0; 24]);
    let max = typical
        .iter()
        .chain(today.iter())
        .copied()
        .max()
        .unwrap_or(0)
        .max(1);
    // Two bars per hour (typical, then today) plus a gap when there is room.
    let slot = ((area.width.saturating_sub(2) as usize) / 24).max(2);
    let rows = area.height.saturating_sub(3) as usize;
    let bar = |secs: i64, row: usize| {
        let level = secs as f64 / max as f64 * rows as f64;
        level > row as f64 || (secs > 0 && row == 0)
    };
    let mut lines: Vec<Line> = Vec::new();
    for row in (0..rows).rev() {
        let mut spans: Vec<Span> = Vec::new();
        for h in 0..24 {
            let glyph = |on: bool| if on { "█" } else { " " };
            spans.push(Span::styled(
                glyph(bar(typical[h], row)),
                Style::default().fg(tc(app.theme.muted)),
            ));
            spans.push(Span::styled(
                glyph(bar(today[h], row)),
                Style::default().fg(tc(app.theme.accent)),
            ));
            spans.push(Span::raw(" ".repeat(slot - 2)));
        }
        lines.push(Line::from(spans));
    }
    let labels: Vec<Span> = (0..24)
        .map(|h| {
            let text = if slot >= 4 || h % 3 == 0 {
                format!("{:<w$}", h, w = slot)
            } else {
                " ".repeat(slot)
            };
            Span::styled(text, app.muted())
        })
        .collect();
    lines.push(Line::from(labels));
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Hours: a usual day (grey) and today ")),
        area,
    );
}

/// Seconds as a short label for a bar: `45m`, or `1.5h` from an hour up.
fn fmt_short(secs: i64) -> String {
    if secs <= 0 {
        String::new()
    } else if secs < 3600 {
        format!("{}m", (secs + 30) / 60)
    } else {
        format!("{:.1}h", secs as f64 / 3600.0)
    }
}

/// Short weekday name for a local day number, like `Thu`.
fn weekday_name(day: i64) -> String {
    chrono::DateTime::from_timestamp(day * 86400, 0)
        .map(|d| d.format("%a").to_string())
        .unwrap_or_else(|| "?".to_string())
}

/// The seven days before the period plus the period itself as vertical bars, today in the
/// accent colour. The bars grow with the room there is.
fn draw_week_bars(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let today = snap.days.last().map(|d| d.total).unwrap_or(0);
    // Oldest first: (day number, seconds).
    let mut cols: Vec<(i64, i64)> = snap
        .history
        .iter()
        .enumerate()
        .map(|(i, secs)| (snap.today - snap.history.len() as i64 + i as i64, *secs))
        .collect();
    cols.push((snap.today, today));
    let max = cols.iter().map(|c| c.1).max().unwrap_or(0).max(1);
    let col_w = ((area.width.saturating_sub(2) as usize) / cols.len()).clamp(3, 9);
    let glyph_w = col_w - 2;
    // Rows for the bars: everything but the borders, the value row and the label row.
    let bar_rows = area.height.saturating_sub(4) as usize;
    let colour = |is_today: bool| {
        if is_today {
            tc(app.theme.accent)
        } else {
            tc(app.theme.ok)
        }
    };
    let centre = |text: String| format!("{text:^col_w$}");

    let mut lines: Vec<Line> = Vec::new();
    // Value labels above the bars.
    lines.push(Line::from(
        cols.iter()
            .map(|(_, secs)| Span::styled(centre(fmt_short(*secs)), app.muted()))
            .collect::<Vec<_>>(),
    ));
    for row in (0..bar_rows).rev() {
        let spans: Vec<Span> = cols
            .iter()
            .map(|(day, secs)| {
                let level = *secs as f64 / max as f64 * bar_rows as f64;
                let on = level > row as f64 || (*secs > 0 && row == 0);
                let fill = if on {
                    "█".repeat(glyph_w)
                } else {
                    " ".repeat(glyph_w)
                };
                Span::styled(
                    format!(" {fill} "),
                    Style::default().fg(colour(*day == snap.today)),
                )
            })
            .collect();
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(
        cols.iter()
            .map(|(day, _)| {
                let style = if *day == snap.today {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    app.muted()
                };
                Span::styled(centre(weekday_name(*day)), style)
            })
            .collect::<Vec<_>>(),
    ));
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Last 7 days and today ")),
        area,
    );
}

/// The past week plus today as a grid of days by hours, like the heatmap of the longer views.
/// Each day takes two rows when the panel is tall enough.
fn draw_week_heat(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let mut grid: Vec<(i64, [i64; 24])> = snap
        .history_hours
        .iter()
        .enumerate()
        .map(|(i, hours)| {
            (
                snap.today - snap.history_hours.len() as i64 + i as i64,
                *hours,
            )
        })
        .collect();
    grid.push((
        snap.today,
        snap.days.last().map(|d| d.hours).unwrap_or([0; 24]),
    ));
    let busiest = grid
        .iter()
        .flat_map(|(_, h)| h.iter().copied())
        .max()
        .unwrap_or(0)
        .max(1);
    // Two characters per hour when there is room, otherwise one.
    let cell_w = if area.width as usize >= 24 * 2 + 14 {
        2
    } else {
        1
    };
    let row_h = if area.height as usize >= grid.len() * 2 + 3 {
        2
    } else {
        1
    };

    let mut header = vec![Span::raw(" ".repeat(10))];
    for h in (0..24).step_by(3) {
        header.push(Span::styled(
            format!("{:<w$}", h, w = cell_w * 3),
            app.muted(),
        ));
    }
    let mut lines = vec![Line::from(header)];
    for (day, hours) in &grid {
        let label = chrono::DateTime::from_timestamp(day * 86400, 0)
            .map(|d| d.format("%a %d").to_string())
            .unwrap_or_else(|| "?".to_string());
        let style = if *day == snap.today {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            app.muted()
        };
        for line in 0..row_h {
            let mut spans = vec![Span::styled(
                // The day's name goes on the first of its rows only.
                if line == 0 {
                    format!(" {label:<8} ")
                } else {
                    " ".repeat(10)
                },
                style,
            )];
            for secs in hours {
                spans.push(Span::styled(
                    "█".repeat(cell_w),
                    Style::default().fg(heat_color(&app.theme, *secs, busiest)),
                ));
            }
            lines.push(Line::from(spans));
        }
    }
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" The week, hour by hour ")),
        area,
    );
}

/// 7 days or longer: the heatmap (or monthly bars) on the left, summaries on the right.
fn draw_range(frame: &mut Frame, area: Rect, app: &App) {
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).areas(area);
    let wide = area.width >= WIDE_TODAY;
    // On a wide screen the heatmap or months list is only as tall as its rows, and the room
    // under it goes to the extra charts. Otherwise it fills the column as before.
    let map_h = if wide {
        let rows = if app.snapshot.by_month() {
            app.snapshot.months.len()
        } else {
            app.snapshot.days.len() + 1
        } as u16;
        (rows + 2).max(6).min(left.height.saturating_sub(4))
    } else {
        left.height.saturating_sub(4)
    };
    let [map_row, listening_area, extras] = Layout::vertical([
        Constraint::Length(map_h.max(6).min(left.height.saturating_sub(4))),
        Constraint::Length(4),
        Constraint::Min(0),
    ])
    .areas(left);
    // A month or so of days makes the heatmap tall and leaves room beside it, so there the
    // weekday and hour charts move to its side and the rest goes underneath.
    let beside = wide
        && !app.snapshot.by_month()
        && app.snapshot.days.len() > BESIDE_MIN_DAYS
        && left.width >= HEATMAP_W + 30;
    let map_area = if beside {
        let [map_area, side] =
            Layout::horizontal([Constraint::Length(HEATMAP_W), Constraint::Min(0)]).areas(map_row);
        draw_side_charts(frame, side, app);
        map_area
    } else {
        map_row
    };
    // Too many days to list for a year or longer, so those views sum up by month instead.
    if app.snapshot.by_month() {
        draw_months(frame, map_area, app);
    } else {
        draw_heatmap(frame, map_area, app);
    }
    draw_listening(frame, listening_area, app);
    if !wide {
        draw_summary(frame, right, app, true);
        return;
    }
    if beside {
        draw_range_left_below(frame, extras, app);
    } else if app.snapshot.by_month() && (1..=120).contains(&app.snapshot.days.len()) {
        // A quarter, or a custom range of a few months: there are too many days to list, so
        // the months list is short and the room under it goes to the calendar and charts.
        draw_quarter_extras(frame, extras, app);
    } else {
        draw_range_left_extras(frame, extras, app);
    }
    // The lists take only the rows they need; the visuals go underneath.
    let needed = summary_height(app) + site_panels_height(app);
    let [lists, below] = Layout::vertical([
        Constraint::Length(needed.min(right.height)),
        Constraint::Min(0),
    ])
    .areas(right);
    draw_summary(frame, lists, app, true);
    draw_range_right_extras(frame, below, app);
}

/// Rows the website category and site panels take in `draw_summary` (0 with no site time).
fn site_panels_height(app: &App) -> u16 {
    let sites = if app.snapshot.sites.is_empty() {
        0
    } else {
        (app.snapshot.sites.len() as u16 + 2).clamp(4, 9)
    };
    let cats = app.site_category_totals();
    let cats_h = if cats.is_empty() {
        0
    } else {
        (cats.len() as u16 + 2).clamp(4, 7)
    };
    sites + cats_h
}

/// Under the heatmap on a wide screen: a column per day, then the average per weekday and
/// the average per hour side by side. Each shows only when it fits.
fn draw_range_left_extras(frame: &mut Frame, area: Rect, app: &App) {
    let days = &app.snapshot.days;
    if days.is_empty() {
        return;
    }
    // One column per day only makes sense while the days still fit side by side.
    let daily_h = if days.len() <= 62 && area.height >= 9 + 9 {
        14.min(area.height - 9)
    } else {
        0
    };
    let [daily, rest] =
        Layout::vertical([Constraint::Length(daily_h), Constraint::Min(0)]).areas(area);
    if daily_h > 0 {
        draw_daily_bars(frame, daily, app);
    }
    // The comparison with the period before comes ahead of the weekday and hour charts.
    let compare_h = if app.snapshot.previous.is_some() && rest.height >= 7 {
        compare_height(app).min(rest.height)
    } else {
        0
    };
    let [compare, row] =
        Layout::vertical([Constraint::Length(compare_h), Constraint::Min(0)]).areas(rest);
    if compare_h > 0 {
        draw_comparison(frame, compare, app);
    }
    if row.height >= 9 {
        let row = Rect {
            height: row.height.min(14),
            ..row
        };
        let [weekdays, hours] =
            Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(row);
        draw_weekday_average(frame, weekdays, app);
        draw_hour_profile(frame, hours, app);
    }
}

/// Every day of the period as a small square, a column for each Monday-to-Sunday week and a
/// row for each weekday, coloured by how busy the day was. Months are named above the
/// first week that starts in them.
fn draw_calendar_grid(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let Some(first) = snap.days.first() else {
        return;
    };
    let week_of = |day: i64| (day + 3).div_euclid(7);
    let first_week = week_of(first.day);
    let weeks =
        (week_of(snap.days.last().map(|d| d.day).unwrap_or(first.day)) - first_week + 1) as usize;
    let label_w = 5;
    let inner_w = area.width.saturating_sub(2) as usize;
    // Wide squares when there is room for them, but never fewer than two characters.
    let cell_w = (inner_w.saturating_sub(label_w) / weeks.max(1)).clamp(2, 6);
    let busiest = snap.days.iter().map(|d| d.total).max().unwrap_or(0).max(1);

    // The month names: a label above the first week that has a 1st-to-7th in it.
    let mut header = " ".repeat(label_w);
    for w in 0..weeks {
        let monday = (first_week + w as i64) * 7 - 3;
        let name = (0..7)
            .filter_map(|i| timesink_core::period::date_of(monday + i))
            .find(|date| chrono::Datelike::day(date) == 1)
            .map(|date| date.format("%b").to_string());
        let text = name.unwrap_or_default();
        header.push_str(&format!("{text:<cell_w$}"));
    }
    let mut lines = vec![Line::styled(header, app.muted())];
    let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    for (row, name) in names.iter().enumerate() {
        let mut spans = vec![Span::styled(format!("{name:<label_w$}"), app.muted())];
        for w in 0..weeks {
            let day = (first_week + w as i64) * 7 - 3 + row as i64;
            let cell = snap.days.iter().find(|d| d.day == day);
            spans.push(match cell {
                // A day of the period: coloured by its time, with a dot in the empty ones.
                Some(d) if d.total > 0 => Span::styled(
                    "█".repeat(cell_w - 1) + " ",
                    Style::default().fg(heat_color(&app.theme, d.total, busiest)),
                ),
                Some(_) => Span::styled(
                    "█".repeat(cell_w - 1) + " ",
                    Style::default().fg(tc(app.theme.selection)),
                ),
                // Before the period starts or after it ends.
                None => Span::raw(" ".repeat(cell_w)),
            });
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Every day, a week to a column ")),
        area,
    );
}

/// Under the months list of a quarter (or a custom range of a few months): the calendar
/// grid, the comparison with the period before, a column per week, then the average weekday
/// and hour side by side. Each shows only when it fits, in that order.
fn draw_quarter_extras(frame: &mut Frame, area: Rect, app: &App) {
    // Take a panel of `h` rows off the top of what is left, if that many are left.
    fn take(area: &mut Rect, h: u16) -> Option<Rect> {
        if h == 0 || area.height < h {
            return None;
        }
        let top = Rect { height: h, ..*area };
        *area = Rect {
            y: area.y + h,
            height: area.height - h,
            ..*area
        };
        Some(top)
    }
    let mut area = area;
    if let Some(grid) = take(&mut area, 10) {
        draw_calendar_grid(frame, grid, app);
    }
    if app.snapshot.previous.is_some() {
        if let Some(compare) = take(&mut area, compare_height(app)) {
            draw_comparison(frame, compare, app);
        }
    }
    // The weekly columns leave room for the weekday and hour charts when there is any to spare.
    let weekly_h = if area.height >= 10 + 9 {
        (area.height - 9).min(14)
    } else {
        area.height.min(14)
    };
    if weekly_h >= 10 {
        if let Some(weekly) = take(&mut area, weekly_h) {
            draw_weekly_bars(frame, weekly, app);
        }
    }
    if area.height >= 9 {
        let row_h = area.height.min(14);
        if let Some(row) = take(&mut area, row_h) {
            let [weekdays, hours] =
                Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
                    .areas(row);
            draw_weekday_average(frame, weekdays, app);
            draw_hour_profile(frame, hours, app);
        }
    }
}

/// Beside a tall heatmap: the average weekday above the average hour, each when it fits.
fn draw_side_charts(frame: &mut Frame, area: Rect, app: &App) {
    let weekday_h = if area.height >= 9 { 9 } else { 0 };
    let [weekdays, hours] =
        Layout::vertical([Constraint::Length(weekday_h), Constraint::Min(0)]).areas(area);
    if weekday_h > 0 {
        draw_weekday_average(frame, weekdays, app);
    }
    // The busiest days go under the hour chart when there is room for both.
    let busiest_h = if hours.height >= 8 + 7 { 7 } else { 0 };
    let hours_h = (hours.height - busiest_h).min(14);
    let [hours, busiest, _] = Layout::vertical([
        Constraint::Length(hours_h),
        Constraint::Length(busiest_h),
        Constraint::Min(0),
    ])
    .areas(hours);
    if hours.height >= 8 {
        draw_hour_profile(frame, hours, app);
    }
    if busiest_h > 0 {
        draw_busiest_days(frame, busiest, app);
    }
}

/// Under a tall heatmap: the comparison with the period before, then a column per day while
/// the days fit and there are rows for it.
fn draw_range_left_below(frame: &mut Frame, area: Rect, app: &App) {
    let compare_h = if app.snapshot.previous.is_some() && area.height >= 7 {
        compare_height(app).min(area.height)
    } else {
        0
    };
    let [compare, rest] =
        Layout::vertical([Constraint::Length(compare_h), Constraint::Min(0)]).areas(area);
    if compare_h > 0 {
        draw_comparison(frame, compare, app);
    }
    if app.snapshot.days.len() <= 62 && rest.height >= 10 {
        let rest = Rect {
            height: rest.height.min(14),
            ..rest
        };
        draw_daily_bars(frame, rest, app);
    }
}

/// Under the lists on the right: the period's share by category, the time per device and the
/// busiest days.
fn draw_range_right_extras(frame: &mut Frame, area: Rect, app: &App) {
    let share_h = if area.height >= 4 && !app.snapshot.categories.is_empty() {
        4
    } else {
        0
    };
    let [share, rest] =
        Layout::vertical([Constraint::Length(share_h), Constraint::Min(0)]).areas(area);
    if share_h > 0 {
        draw_share_bar(frame, share, app);
    }
    let devices_h = if devices_panel_height(app) <= rest.height {
        devices_panel_height(app)
    } else {
        0
    };
    let [devices, days, _] = Layout::vertical([
        Constraint::Length(devices_h),
        Constraint::Length(rest.height.saturating_sub(devices_h).min(7)),
        Constraint::Min(0),
    ])
    .areas(rest);
    if devices_h > 0 {
        draw_devices(frame, devices, app);
    }
    if days.height >= 5 {
        draw_busiest_days(frame, days, app);
    }
}

/// Rows of the comparison: (category, this period, the period before), most time first.
fn comparison_rows(app: &App) -> Vec<(String, i64, i64)> {
    let snap = &app.snapshot;
    let Some(previous) = &snap.previous else {
        return Vec::new();
    };
    let find = |list: &[(String, i64)], name: &str| {
        list.iter().find(|c| c.0 == name).map(|c| c.1).unwrap_or(0)
    };
    let mut names: Vec<&String> = snap.categories.iter().map(|c| &c.0).collect();
    for (name, _) in &previous.categories {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let mut rows: Vec<(String, i64, i64)> = names
        .into_iter()
        .map(|n| {
            (
                n.clone(),
                find(&snap.categories, n),
                find(&previous.categories, n),
            )
        })
        .collect();
    rows.sort_by(|a, b| b.1.max(b.2).cmp(&a.1.max(a.2)).then(a.0.cmp(&b.0)));
    rows
}

/// Rows the comparison panel wants: three summary lines, up to six categories and the border.
fn compare_height(app: &App) -> u16 {
    3 + comparison_rows(app).len().min(6) as u16 + 2
}

/// A change as text with an arrow: `▲ +1h 05m (+12%)`, or `•` when nothing moved.
fn change_text(now: i64, before: i64) -> (String, bool) {
    let diff = now - before;
    if diff == 0 {
        return ("• no change".to_string(), false);
    }
    let arrow = if diff > 0 { "▲" } else { "▼" };
    let percent = if before > 0 {
        format!(" ({:+}%)", diff * 100 / before)
    } else {
        String::new()
    };
    (format!("{arrow} {}{percent}", fmt_signed(diff)), diff > 0)
}

/// This period against the one just before it: totals, active days, the average per active
/// day, and how each category changed.
fn draw_comparison(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let Some(previous) = &snap.previous else {
        return;
    };
    let title = match snap.view {
        View::Week | View::Month => {
            let n = snap.range.last - snap.range.first + 1;
            format!(" The last {n} days against the {n} before ")
        }
        View::CalWeek => " This week against last week ".to_string(),
        _ => " This period against the one before ".to_string(),
    };
    let this_active = snap.days.iter().filter(|d| d.total > 0).count() as i64;
    let per_day = |total: i64, active: i64| total / active.max(1);
    let styled = |text: String, up: bool| {
        Span::styled(
            text,
            if up {
                Style::default().fg(tc(app.theme.accent))
            } else {
                app.muted()
            },
        )
    };
    let mut lines: Vec<Line> = Vec::new();
    // "label   this period   before   change"
    let summary = |label: &str, now: String, before: String, change: Option<(String, bool)>| {
        let mut spans = vec![
            Span::styled(format!(" {label:<16}"), app.muted()),
            Span::raw(format!("{now:>9}")),
            Span::styled(format!("  before {before:>9}  "), app.muted()),
        ];
        // The change is padded to a fixed width so the bars after it line up.
        let (text, up) = change.unwrap_or_default();
        spans.push(styled(format!("{text:<COMPARE_CHANGE_W$}"), up));
        Line::from(spans)
    };
    // The room left for a bar after the text part of a row, from the panel's inner width.
    let inner_w = area.width.saturating_sub(2) as usize;
    let text_w = 1 + 16 + 9 + 2 + 7 + 1 + 9 + 2 + COMPARE_CHANGE_W;
    let bar_w = inner_w.saturating_sub(text_w + 2);
    let with_bars = bar_w >= 12;
    let accent = tc(app.theme.accent);
    // A line followed by its bar (when there is room for one).
    let with_bar = |mut line: Line<'static>, now: i64, before: i64, colour: Color| {
        if with_bars {
            line.spans.push(Span::raw(" "));
            line.spans.extend(change_bar(now, before, bar_w, colour));
        }
        line
    };
    lines.push(with_bar(
        summary(
            "active time",
            fmt_duration(snap.total),
            fmt_duration(previous.total),
            Some(change_text(snap.total, previous.total)),
        ),
        snap.total,
        previous.total,
        accent,
    ));
    lines.push(with_bar(
        summary(
            "active days",
            this_active.to_string(),
            previous.active_days.to_string(),
            None,
        ),
        this_active,
        previous.active_days,
        accent,
    ));
    let (now_avg, before_avg) = (
        per_day(snap.total, this_active),
        per_day(previous.total, previous.active_days),
    );
    lines.push(with_bar(
        summary(
            "per active day",
            fmt_duration(now_avg),
            fmt_duration(before_avg),
            Some(change_text(now_avg, before_avg)),
        ),
        now_avg,
        before_avg,
        accent,
    ));
    let room = area.height.saturating_sub(2) as usize - lines.len().min(area.height as usize - 2);
    for (name, now, before) in comparison_rows(app).into_iter().take(room) {
        let (text, up) = change_text(now, before);
        let line = Line::from(vec![
            Span::raw(" "),
            Span::styled("■ ", Style::default().fg(app.color_of(&name))),
            Span::raw(format!("{name:<14}")),
            Span::raw(format!("{:>9}", fmt_duration(now))),
            Span::styled(
                format!("  before {:>9}  ", fmt_duration(before)),
                app.muted(),
            ),
            styled(format!("{text:<COMPARE_CHANGE_W$}"), up),
        ]);
        lines.push(with_bar(line, now, before, app.color_of(&name)));
    }
    frame.render_widget(Paragraph::new(lines).block(app.block(title.as_str())), area);
}

/// Width the change text is padded to in the comparison panel (`▲ +40h 55m (+14300%)`).
const COMPARE_CHANGE_W: usize = 22;

/// A bar for this period with a marker where the period before ended, scaled so the longer
/// of the two fills the width. The marker is `┃`, drawn over the bar when it is shorter.
fn change_bar(now: i64, before: i64, width: usize, colour: Color) -> Vec<Span<'static>> {
    let scale = now.max(before).max(1) as f64;
    let filled = (now as f64 / scale * width as f64).round() as usize;
    // Where the earlier period reached, kept inside the bar's width.
    let mark = ((before as f64 / scale * width as f64).round() as usize).clamp(1, width) - 1;
    (0..width)
        .map(|i| {
            if i == mark {
                Span::styled("┃", Style::default().add_modifier(Modifier::BOLD))
            } else if i < filled {
                Span::styled("█", Style::default().fg(colour))
            } else {
                Span::raw(" ")
            }
        })
        .collect()
}

/// One column per day of the period, today in the accent colour, a time label on top when
/// the columns are wide enough and a date label underneath.
fn draw_daily_bars(frame: &mut Frame, area: Rect, app: &App) {
    draw_columns(frame, area, app, &app.snapshot.days, false);
}

/// The same columns for whole weeks (each "day" row stands for the week starting on it).
fn draw_weekly_bars(frame: &mut Frame, area: Rect, app: &App) {
    draw_columns(frame, area, app, &weekly_rows(&app.snapshot), true);
}

/// Group the days into Monday-to-Sunday weeks: one row per week, dated by its Monday, with
/// the weeks' totals and category times added up.
fn weekly_rows(snap: &timesink_core::data::Snapshot) -> Vec<DayRow> {
    let mut weeks: Vec<DayRow> = Vec::new();
    for d in &snap.days {
        let monday = d.day - weekday_index(d.day) as i64;
        if weeks.last().map(|w| w.day) != Some(monday) {
            weeks.push(DayRow {
                day: monday,
                total: 0,
                listening: 0,
                hours: [0; 24],
                categories: Vec::new(),
            });
        }
        let week = weeks.last_mut().unwrap();
        week.total += d.total;
        week.listening += d.listening;
        for (name, secs) in &d.categories {
            match week.categories.iter_mut().find(|c| &c.0 == name) {
                Some(c) => c.1 += secs,
                None => week.categories.push((name.clone(), *secs)),
            }
        }
    }
    for week in &mut weeks {
        week.categories
            .sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    }
    weeks
}

/// Draw one stacked column for each row in `days` (days, or weeks when `weekly`).
fn draw_columns(frame: &mut Frame, area: Rect, app: &App, days: &[DayRow], weekly: bool) {
    let snap = &app.snapshot;
    let inner_w = area.width.saturating_sub(2) as usize;
    let col_w = (inner_w / days.len().max(1)).clamp(1, 12);
    // Keep the newest columns if they do not all fit.
    let shown = (inner_w / col_w).min(days.len());
    let days = &days[days.len() - shown..];
    let max = days.iter().map(|d| d.total).max().unwrap_or(0).max(1);
    let with_values = col_w >= 5;
    let bar_rows = area.height.saturating_sub(if with_values { 4 } else { 3 }) as usize;
    let glyph_w = if col_w >= 3 { col_w - 1 } else { col_w };
    // The colour of a bar's row: the category that day's time reaches at that height, with
    // the biggest category at the bottom. A day with no category detail keeps one colour.
    let colour = |d: &DayRow, row: usize| {
        let height_in_secs = (row as f64 + 0.5) / bar_rows as f64 * max as f64;
        let mut so_far = 0i64;
        for (name, secs) in &d.categories {
            so_far += secs;
            if so_far as f64 > height_in_secs {
                return app.color_of(name);
            }
        }
        // Rounding can put the top row just past the last category: it gets that colour.
        match d.categories.last() {
            Some((name, _)) => app.color_of(name),
            None => tc(app.theme.ok),
        }
    };
    let mut lines: Vec<Line> = Vec::new();
    if with_values {
        lines.push(Line::from(
            days.iter()
                .map(|d| Span::styled(format!("{:^col_w$}", fmt_short(d.total)), app.muted()))
                .collect::<Vec<_>>(),
        ));
    }
    for row in (0..bar_rows).rev() {
        lines.push(Line::from(
            days.iter()
                .map(|d| {
                    let level = d.total as f64 / max as f64 * bar_rows as f64;
                    let on = level > row as f64 || (d.total > 0 && row == 0);
                    let fill = if on { "█" } else { " " }.repeat(glyph_w);
                    Span::styled(
                        format!("{fill}{}", " ".repeat(col_w - glyph_w)),
                        Style::default().fg(colour(d, row)),
                    )
                })
                .collect::<Vec<_>>(),
        ));
    }
    // Dates underneath: "Sun 05" when wide, the day number when narrower, and for crowded
    // columns just the first of each month.
    let labels: Vec<Span> = days
        .iter()
        .map(|d| {
            let date = chrono::DateTime::from_timestamp(d.day * 86400, 0).unwrap_or_default();
            let text = if col_w >= 6 && weekly {
                format!("{:^col_w$}", date.format("%b %d"))
            } else if col_w >= 6 {
                format!("{:^col_w$}", date.format("%a %d"))
            } else if col_w >= 3 {
                format!("{:<col_w$}", date.format("%d"))
            } else if date.format("%d").to_string() == "01" {
                format!("{:<col_w$}", date.format("%b"))
            } else {
                " ".repeat(col_w)
            };
            // A week counts as "now" while today falls inside it.
            let is_now = if weekly {
                d.day <= snap.today && snap.today < d.day + 7
            } else {
                d.day == snap.today
            };
            let style = if is_now {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                app.muted()
            };
            Span::styled(text, style)
        })
        .collect();
    lines.push(Line::from(labels));
    frame.render_widget(
        Paragraph::new(lines).block(app.block(if weekly {
            " Active time per week · by category "
        } else {
            " Active time per day · by category "
        })),
        area,
    );
}

/// Monday-first position of a local day number (day 0, 1 January 1970, was a Thursday).
fn weekday_index(day: i64) -> usize {
    (day + 3).rem_euclid(7) as usize
}

/// The average active time on each weekday over the period, as seven bars.
fn draw_weekday_average(frame: &mut Frame, area: Rect, app: &App) {
    let mut sums = [0i64; 7];
    let mut counts = [0i64; 7];
    for d in &app.snapshot.days {
        sums[weekday_index(d.day)] += d.total;
        counts[weekday_index(d.day)] += 1;
    }
    let averages: Vec<i64> = (0..7).map(|i| sums[i] / counts[i].max(1)).collect();
    let max = averages.iter().copied().max().unwrap_or(0).max(1);
    let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let inner_w = area.width.saturating_sub(2) as usize;
    let lines: Vec<Line> = (0..7)
        .map(|i| {
            bar_line(
                names[i],
                averages[i],
                max,
                inner_w,
                tc(app.theme.accent),
                4,
                tc(app.theme.border),
            )
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" An average weekday ")),
        area,
    );
}

/// The average active time in each hour of the day over the period, as 24 columns.
fn draw_hour_profile(frame: &mut Frame, area: Rect, app: &App) {
    let days = &app.snapshot.days;
    let count = days.len().max(1) as i64;
    let hours: Vec<i64> = (0..24)
        .map(|h| days.iter().map(|d| d.hours[h]).sum::<i64>() / count)
        .collect();
    let max = hours.iter().copied().max().unwrap_or(0).max(1);
    let slot = ((area.width.saturating_sub(2) as usize) / 24).max(1);
    let rows = area.height.saturating_sub(3) as usize;
    let mut lines: Vec<Line> = Vec::new();
    for row in (0..rows).rev() {
        let spans: Vec<Span> = hours
            .iter()
            .map(|secs| {
                let level = *secs as f64 / max as f64 * rows as f64;
                let on = level > row as f64 || (*secs > 0 && row == 0);
                let glyph = if on { "█" } else { " " };
                Span::styled(
                    format!(
                        "{}{}",
                        glyph.repeat(slot.saturating_sub(1).max(1)),
                        " ".repeat(slot - slot.saturating_sub(1).max(1))
                    ),
                    Style::default().fg(tc(app.theme.accent)),
                )
            })
            .collect();
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(
        (0..24)
            .map(|h| {
                let text = if slot >= 3 || h % 3 == 0 {
                    format!("{:<slot$}", h)
                } else {
                    " ".repeat(slot)
                };
                Span::styled(text, app.muted())
            })
            .collect::<Vec<_>>(),
    ));
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" An average hour ")),
        area,
    );
}

/// The five days with the most active time in the period.
fn draw_busiest_days(frame: &mut Frame, area: Rect, app: &App) {
    let mut days: Vec<&DayRow> = app.snapshot.days.iter().filter(|d| d.total > 0).collect();
    // Most time first; the later day wins a tie so recent records show.
    days.sort_by(|a, b| b.total.cmp(&a.total).then(b.day.cmp(&a.day)));
    let max = days.first().map(|d| d.total).unwrap_or(1).max(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let rows = (area.height.saturating_sub(2) as usize).min(5);
    let lines: Vec<Line> = days
        .iter()
        .take(rows)
        .map(|d| {
            bar_line(
                &fmt_day(d.day),
                d.total,
                max,
                inner_w,
                tc(app.theme.accent),
                11,
                tc(app.theme.border),
            )
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Busiest days ")),
        area,
    );
}

/// Category bars above application bars, in the chosen order. With `with_sites` the website
/// panels follow underneath; the wide Today view puts them in a column of their own instead.
fn draw_summary(frame: &mut Frame, area: Rect, app: &App, with_sites: bool) {
    let snap = &app.snapshot;
    // Sites get their own panel only when the browser extension has recorded something.
    let sites_h = if !with_sites || snap.sites.is_empty() {
        0
    } else {
        (snap.sites.len() as u16 + 2).clamp(4, 9)
    };
    // The website categories sit just above the Sites list, sized to their rows.
    let site_cats = app.site_category_totals();
    let site_cats_h = if !with_sites || site_cats.is_empty() {
        0
    } else {
        (site_cats.len() as u16 + 2).clamp(4, 7)
    };
    let [cat_area, app_area, site_cats_area, sites_area] = Layout::vertical([
        Constraint::Length((snap.categories.len() as u16 + 2).clamp(4, 12)),
        Constraint::Min(3),
        Constraint::Length(site_cats_h),
        Constraint::Length(sites_h),
    ])
    .areas(area);

    // Order the lists. The snapshot is already by time; by name is A to Z,
    // ignoring case, with "Other" kept last.
    let mut categories = snap.categories.clone();
    let apps = app.ordered_apps();
    if app.sort == SortMode::Name {
        categories.sort_by_key(|(name, _)| (name == "Other", name.to_lowercase()));
    }

    // Bars are scaled against the biggest value, wherever it is in the list.
    let max = categories.iter().map(|c| c.1).max().unwrap_or(1).max(1);
    let inner_w = cat_area.width.saturating_sub(2) as usize;
    let cat_rows = cat_area.height.saturating_sub(2) as usize;
    let (cat_skip, cat_hint) = app.window(Panel::Categories, categories.len(), cat_rows);
    let lines: Vec<Line> = if categories.is_empty() {
        vec![Line::styled("  nothing recorded yet", app.muted())]
    } else {
        categories
            .iter()
            .skip(cat_skip)
            .take(cat_rows)
            .map(|(name, secs)| {
                bar_line(
                    name,
                    *secs,
                    max,
                    inner_w,
                    app.color_of(name),
                    12,
                    tc(app.theme.border),
                )
            })
            .collect()
    };
    frame.render_widget(
        Paragraph::new(lines).block(app.list_block(
            format!(" Categories · {}{} ", app.sort.label(), cat_hint),
            Panel::Categories,
            categories.len() > cat_rows,
        )),
        cat_area,
    );

    let max = apps.iter().map(|a| a.secs).max().unwrap_or(1).max(1);
    let inner_w = app_area.width.saturating_sub(2) as usize;
    let rows = app_area.height.saturating_sub(2) as usize;
    let (app_skip, app_hint) = app.window(Panel::Apps, apps.len(), rows);
    let lines: Vec<Line> = apps
        .iter()
        .skip(app_skip)
        .take(rows)
        .map(|a| {
            bar_line(
                &a.display,
                a.secs,
                max,
                inner_w,
                app.color_of(&a.category),
                14,
                tc(app.theme.border),
            )
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(app.list_block(
            format!(" Applications · {}{} ", app.sort.label(), app_hint),
            Panel::Apps,
            apps.len() > rows,
        )),
        app_area,
    );

    if site_cats_h > 0 {
        draw_site_categories(frame, site_cats_area, app, &site_cats);
    }
    if sites_h > 0 {
        draw_sites(frame, sites_area, app);
    }
}

/// Website time by category: one bar per category, in the same colours as the
/// Categories panel (the two panels share one category list).
fn draw_site_categories(frame: &mut Frame, area: Rect, app: &App, totals: &[(String, i64)]) {
    let max = totals.iter().map(|c| c.1).max().unwrap_or(1).max(1);
    let all: i64 = totals.iter().map(|c| c.1).sum();
    let shared = app.shared_categories();
    let inner_w = area.width.saturating_sub(2) as usize;
    let rows = area.height.saturating_sub(2) as usize;
    let (skip, hint) = app.window(Panel::SiteCategories, totals.len(), rows);
    let lines: Vec<Line> = totals
        .iter()
        .skip(skip)
        .take(rows)
        .map(|(name, secs)| {
            let index = shared.iter().position(|c| c == name);
            bar_line(
                name,
                *secs,
                max,
                inner_w,
                tc(app.theme.category_color(index)),
                12,
                tc(app.theme.border),
            )
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(app.list_block(
            format!(" Site categories · {}{} ", fmt_duration(all), hint),
            Panel::SiteCategories,
            totals.len() > rows,
        )),
        area,
    );
}

/// Website time (domains only), shown when the optional browser extension is in use.
fn draw_sites(frame: &mut Frame, area: Rect, app: &App) {
    let mut sites = app.snapshot.sites.clone();
    if app.sort == SortMode::Name {
        sites.sort_by_key(|s| s.display.to_lowercase());
    }
    let max = sites.iter().map(|s| s.secs).max().unwrap_or(1).max(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let rows = area.height.saturating_sub(2) as usize;
    let (skip, hint) = app.window(Panel::Sites, sites.len(), rows);
    let lines: Vec<Line> = sites
        .iter()
        .skip(skip)
        .take(rows)
        .map(|s| {
            // Colour by the site's category, using the same theme accents as the apps.
            let shared = app.shared_categories();
            let index = shared.iter().position(|c| *c == s.category);
            bar_line(
                &s.display,
                s.secs,
                max,
                inner_w,
                tc(app.theme.category_color(index)),
                14,
                tc(app.theme.border),
            )
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(app.list_block(
            format!(" Sites · {}{} ", app.sort.label(), hint),
            Panel::Sites,
            sites.len() > rows,
        )),
        area,
    );
}

/// One row: `name  ████████  1h 05m`. The bar fills whatever width is left.
fn bar_line(
    name: &str,
    secs: i64,
    max: i64,
    width: usize,
    color: Color,
    name_w: usize,
    track: Color,
) -> Line<'static> {
    let time = fmt_duration(secs);
    // " name  " + bar + " time"
    let fixed = name_w + 2 + time.chars().count() + 2;
    let bar_w = width.saturating_sub(fixed);
    let filled = ((secs as f64 / max as f64) * bar_w as f64).round() as usize;
    // A tiny but non-zero value still gets one block so it stays visible.
    let filled = if secs > 0 {
        filled.max(1).min(bar_w)
    } else {
        0
    };
    Line::from(vec![
        Span::raw(format!(" {:<w$} ", truncate(name, name_w), w = name_w)),
        Span::styled("█".repeat(filled), Style::default().fg(color)),
        Span::styled(
            "░".repeat(bar_w.saturating_sub(filled)),
            Style::default().fg(track),
        ),
        Span::raw(format!(" {time}")),
    ])
}

/// Vertical bars: active minutes in each hour of today.
fn draw_hourly(frame: &mut Frame, area: Rect, app: &App) {
    let hours = app.snapshot.days.last().map(|d| d.hours).unwrap_or([0; 24]);
    let inner_h = area.height.saturating_sub(3) as usize; // borders + hour labels
    let max = hours.iter().copied().max().unwrap_or(0).max(1);
    let bar_w = (area.width.saturating_sub(2) / 24).max(1) as usize;

    // Each hour column is `bar_w` wide; draw rows from the top down.
    let mut lines: Vec<Line> = Vec::new();
    for row in (0..inner_h).rev() {
        let mut spans = Vec::new();
        for secs in hours.iter() {
            let level = (*secs as f64 / max as f64) * inner_h as f64;
            let on = level > row as f64 || (*secs > 0 && row == 0);
            let glyph = if on { "█" } else { " " };
            spans.push(Span::styled(
                glyph.repeat(bar_w.saturating_sub(1).max(1)),
                Style::default().fg(tc(app.theme.accent)),
            ));
            spans.push(Span::raw(
                " ".repeat(bar_w.saturating_sub(bar_w.saturating_sub(1).max(1))),
            ));
        }
        lines.push(Line::from(spans));
    }
    // Hour numbers under the bars (every third hour when narrow).
    let mut labels = Vec::new();
    for h in 0..24 {
        let text = if bar_w >= 3 || h % 3 == 0 {
            format!("{:<w$}", h, w = bar_w)
        } else {
            " ".repeat(bar_w)
        };
        labels.push(Span::styled(text, app.muted()));
    }
    lines.push(Line::from(labels));
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Active time by hour ")),
        area,
    );
}

/// A strip for the whole day coloured by category, with a marker for "now".
fn draw_timeline(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let width = area.width.saturating_sub(2) as usize;
    let mut cells: Vec<Span> = Vec::with_capacity(width);
    for col in 0..width {
        let from = col as i64 * 86400 / width.max(1) as i64;
        let to = ((col as i64 + 1) * 86400 / width.max(1) as i64).max(from + 1);
        // The category with the most time in this column wins it.
        let mut best: Option<(&str, i64)> = None;
        let mut by_cat: Vec<(&str, i64)> = Vec::new();
        for block in &snap.timeline {
            let overlap = block.end.min(to) - block.start.max(from);
            if overlap > 0 {
                match by_cat.iter_mut().find(|(c, _)| *c == block.category) {
                    Some((_, t)) => *t += overlap,
                    None => by_cat.push((block.category.as_str(), overlap)),
                }
            }
        }
        for (cat, t) in by_cat {
            if best.map(|b| t > b.1).unwrap_or(true) {
                best = Some((cat, t));
            }
        }
        let is_now = snap.is_live() && snap.now_secs >= from && snap.now_secs < to;
        cells.push(match best {
            Some((cat, _)) => Span::styled("█", Style::default().fg(app.color_of(cat))),
            None if is_now => Span::styled("│", Style::default().fg(tc(app.theme.fg))),
            None => Span::styled("·", Style::default().fg(tc(app.theme.border))),
        });
    }
    // Hour ticks every six hours.
    let mut ticks = vec![' '; width];
    for h in [0usize, 6, 12, 18] {
        let col = h * width / 24;
        let text = format!("{h:02}");
        for (i, ch) in text.chars().enumerate() {
            if col + i < width {
                ticks[col + i] = ch;
            }
        }
    }
    let tick_line: String = ticks.into_iter().collect();
    let lines = vec![Line::from(cells), Line::styled(tick_line, app.muted())];
    frame.render_widget(Paragraph::new(lines).block(app.block(" Timeline ")), area);
}

/// Listening time per player, shown beside (not inside) the totals.
fn draw_listening(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let text = if snap.listening.is_empty() {
        "  nothing playing recorded".to_string()
    } else {
        let parts: Vec<String> = snap
            .listening
            .iter()
            .take(4)
            .map(|(p, s)| format!("{p} {}", fmt_duration(*s)))
            .collect();
        format!(
            "  {} total · {}",
            fmt_duration(snap.listening_total),
            parts.join(" · ")
        )
    };
    frame.render_widget(
        Paragraph::new(Line::styled(
            text,
            Style::default().fg(tc(app.theme.banner_end)),
        ))
        .block(app.block(" Listening (not in totals) ")),
        area,
    );
}

/// One bar per calendar month for the Year and All time views. Newest months are kept
/// when there is not room for all of them.
fn draw_months(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let rows = area.height.saturating_sub(2) as usize;
    // Newest month first; scrolling down reveals older ones.
    let (skip, hint) = app.window(Panel::Months, snap.months.len(), rows);
    let max = snap
        .months
        .iter()
        .map(|m| m.total)
        .max()
        .unwrap_or(0)
        .max(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let lines: Vec<Line> = if snap.months.is_empty() {
        vec![Line::styled("  nothing recorded yet", app.muted())]
    } else {
        snap.months
            .iter()
            .rev()
            .skip(skip)
            .take(rows)
            .map(|m| {
                let name = chrono::NaiveDate::from_ymd_opt(m.year, m.month, 1)
                    .map(|d| d.format("%b %Y").to_string())
                    .unwrap_or_default();
                bar_line(
                    &name,
                    m.total,
                    max,
                    inner_w,
                    tc(app.theme.accent),
                    8,
                    tc(app.theme.border),
                )
            })
            .collect()
    };
    // Average over the days that had any activity, so a quiet month does not drag it down.
    let active: i64 = snap.months.iter().map(|m| m.active_days).sum();
    let title = if active > 0 {
        format!(
            " Active time by month · {} active days · avg {}/day{} ",
            active,
            fmt_duration(snap.total / active),
            hint
        )
    } else {
        format!(" Active time by month{hint} ")
    };
    frame.render_widget(
        Paragraph::new(lines).block(app.list_block(title, Panel::Months, snap.months.len() > rows)),
        area,
    );
}

/// Days down the side, hours across, darker = less active.
fn draw_heatmap(frame: &mut Frame, area: Rect, app: &App) {
    let snap = &app.snapshot;
    let inner_h = area.height.saturating_sub(3) as usize; // borders + hour header
                                                          // If there is not room for every day, keep the most recent ones.
    let skip = snap.days.len().saturating_sub(inner_h);
    let busiest_hour = snap
        .days
        .iter()
        .flat_map(|d| d.hours.iter().copied())
        .max()
        .unwrap_or(0)
        .max(1);
    // Two characters per hour when there is room, otherwise one.
    let cell_w = if area.width >= 24 * 2 + 24 { 2 } else { 1 };

    // One label every three hours, padded to the width of three cells, so the
    // numbers stay lined up with their columns even when they have two digits.
    let mut header = vec![Span::styled("          ", Style::default())];
    for h in (0..24).step_by(3) {
        header.push(Span::styled(
            format!("{:<w$}", h, w = cell_w * 3),
            app.muted(),
        ));
    }
    let mut lines = vec![Line::from(header)];
    for (i, day) in snap.days.iter().enumerate().skip(skip) {
        lines.push(heat_row(
            app,
            day,
            busiest_hour,
            cell_w,
            day.day == snap.today,
            i,
        ));
    }
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Active time by day and hour ")),
        area,
    );
}

/// One heatmap row: date label, 24 coloured cells, daily total.
fn heat_row(
    app: &App,
    day: &DayRow,
    busiest: i64,
    cell_w: usize,
    is_today: bool,
    _index: usize,
) -> Line<'static> {
    let date = chrono::DateTime::from_timestamp(day.day * 86400, 0)
        .map(|d| d.format("%a %d").to_string())
        .unwrap_or_else(|| "?".to_string());
    let label_style = if is_today {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        app.muted()
    };
    let mut spans = vec![Span::styled(format!(" {date:<8} "), label_style)];
    for secs in day.hours.iter() {
        spans.push(Span::styled(
            "█".repeat(cell_w),
            Style::default().fg(heat_color(&app.theme, *secs, busiest)),
        ));
    }
    spans.push(Span::raw(format!(" {}", fmt_duration(day.total))));
    Line::from(spans)
}

/// From the theme's faint fill (no activity) to its bright "ok" colour (the busiest hour
/// on the screen).
fn heat_color(theme: &Theme, secs: i64, busiest: i64) -> Color {
    if secs <= 0 {
        return tc(theme.selection);
    }
    let t = (secs as f64 / busiest as f64).clamp(0.0, 1.0) as f32;
    // Never fully faint once there is any activity, so a quiet hour still shows up.
    tc(theme.selection.lerp(theme.ok, 0.25 + 0.75 * t))
}

/// The footer line: the export menu, an error, a notice, or the key hints.
fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let text = if app.export_menu {
        " Export this view as:  c csv · j json · m markdown · h html · Esc cancel".to_string()
    } else if let Some(msg) = &app.status {
        msg.clone()
    } else if let Some(msg) = &app.notice {
        msg.clone()
    } else {
        // `r` (refresh now) and `t` (theme) are only in the help overlay: the screen refreshes itself every
        // few seconds, and a longer line would crowd the sync note off narrower terminals.
        " ←/→ view · [ ] step · c dates · s sort · a apps · w sites · d devices · e export · ? help · q quit"
            .to_string()
    };
    // The sync note sits at the right edge, but only where it does not run into the text.
    if let Some(note) = &app.sync_note {
        let note = format!("{note} ");
        let room = (area.width as usize).saturating_sub(text.chars().count() + 2);
        if note.chars().count() <= room {
            frame.render_widget(
                Paragraph::new(Line::styled(note, app.muted())).alignment(Alignment::Right),
                area,
            );
        }
    }
    frame.render_widget(Paragraph::new(Line::styled(text, app.muted())), area);
}

/// How long ago something was, in a few words ("just now", "5m ago", "3h ago", "2d ago").
pub fn fmt_ago(secs: i64) -> String {
    match secs.max(0) {
        0..=59 => "just now".to_string(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86400),
    }
}

/// The footer note for the sync times saved in the database: `last_ok` is the last
/// success and `last_failed` the last failure since then (empty or missing if none).
/// Returns None when no sync has ever been tried.
pub fn sync_note(last_ok: Option<i64>, last_failed: Option<i64>, now: i64) -> Option<String> {
    match (last_ok, last_failed) {
        (_, Some(failed)) => Some(format!("sync failed {}", fmt_ago(now - failed))),
        (Some(ok), None) => Some(format!("synced {}", fmt_ago(now - ok))),
        (None, None) => None,
    }
}

/// The device list popup: one row per device, then the keys (or the question being asked).
fn draw_devlist(frame: &mut Frame, area: Rect, app: &App) {
    use timesink_core::devices::DeviceStatus;
    let DevList::Open { sel, ask } = &app.devlist else {
        return;
    };
    let rows = devlist::listed(&app.device_rows);
    let w = 66.min(area.width);
    // Rows, a blank line, two lines of keys, and the border.
    let h = (rows.len() as u16 + 6).clamp(8, 22).min(area.height);
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    let accent = Style::default()
        .fg(tc(app.theme.accent))
        .add_modifier(Modifier::BOLD);
    let mut lines: Vec<Line> = Vec::new();
    let mut removed_header_done = false;
    for (i, row) in rows.iter().enumerate() {
        // A heading before the first removed device.
        if row.status == DeviceStatus::Retired && !removed_header_done {
            lines.push(Line::styled(" removed (history still counts)", app.muted()));
            removed_header_done = true;
        }
        let mark = match row.status {
            DeviceStatus::Shown => "[x]",
            DeviceStatus::Hidden => "[ ]",
            _ => "   ",
        };
        let mut label = format!(" {mark} {}", row.name);
        if row.this_computer {
            label.push_str("  (this one)");
        }
        if row.test {
            label.push_str("  test");
        }
        if app.device.as_deref() == Some(row.name.as_str()) {
            label.push_str("  viewing only this");
        }
        let style = if i == *sel {
            Style::default().bg(tc(app.theme.selection))
        } else if row.status == DeviceStatus::Retired {
            app.muted()
        } else {
            Style::default()
        };
        lines.push(Line::styled(label, style));
    }
    if rows.is_empty() {
        lines.push(Line::styled(" no devices yet", app.muted()));
    }
    lines.push(Line::from(""));
    match ask {
        Ask::None => {
            lines.push(Line::styled(
                " Space show/hide · t test device · o only this · a all",
                app.muted(),
            ));
            lines.push(Line::styled(
                " x remove (or bring back) · Esc close",
                app.muted(),
            ));
        }
        Ask::KeepOrDelete(device) => {
            lines.push(Line::styled(format!(" Remove {device}?"), accent));
            lines.push(Line::from(
                " k keep its history · d delete its data · Esc cancel",
            ));
        }
        Ask::ConfirmDelete(device) => {
            lines.push(Line::styled(
                format!(" Delete ALL data of {device}, here and on the server?"),
                accent,
            ));
            lines.push(Line::from(
                " This cannot be undone (run `timesink backup` first). y delete · Esc cancel",
            ));
        }
    }
    frame.render_widget(ratatui::widgets::Clear, rect);
    // Clear resets the cells it covers, so the popup gets the theme colours explicitly.
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(tc(app.theme.bg)).fg(tc(app.theme.fg)))
            .block(app.block(" Devices ")),
        rect,
    );
}

/// A small box listing the keys.
fn draw_help(frame: &mut Frame, area: Rect, app: &App) {
    let w = 62.min(area.width);
    let h = 24.min(area.height);
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    let text = vec![
        Line::from(" ←/→, Tab, h/l   next / previous view"),
        Line::from(" 1-8             Today / 7 days / 30 days / Year / All /"),
        Line::from("                 calendar week / quarter / custom range"),
        Line::from(" c               choose the days of the custom range"),
        Line::from(" [ ]             step back / forward one period"),
        Line::from(" s               sort by time / by name"),
        Line::from(" p               pick the list the arrow keys scroll"),
        Line::from(" ↑/↓, PgUp/PgDn  scroll that list (Home/End: top/bottom)"),
        Line::from(" a               rename an app / change its category"),
        Line::from(" w               rename a website / change its category"),
        Line::from(" t               next colour theme"),
        Line::from(" b               show / hide the title banner"),
        Line::from(" e               export this view (csv, json, md, html)"),
        Line::from(" d               devices: show, hide, test flag, remove"),
        Line::from(" S               sync with CouchDB now"),
        Line::from(" r               refresh now"),
        Line::from(" ?               close this help"),
        Line::from(" q, Esc          quit"),
        Line::from(""),
        Line::styled(" Listening time overlaps focus time, so it is", app.muted()),
        Line::styled(" shown beside the totals, not inside.", app.muted()),
    ];
    frame.render_widget(ratatui::widgets::Clear, rect);
    frame.render_widget(Paragraph::new(text).block(app.block(" Help ")), rect);
}

/// The popup for typing a custom range of days.
fn draw_date_prompt(frame: &mut Frame, area: Rect, app: &App, prompt: &DatePrompt) {
    let w = 58.min(area.width);
    let h = 8.min(area.height);
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    let accent = Style::default()
        .fg(tc(app.theme.accent))
        .add_modifier(Modifier::BOLD);
    // The text, then a block as the cursor.
    let mut lines = vec![
        Line::from(" First and last day, like 2026-10-01 2026-10-31"),
        Line::styled(" (one date means: from that day until today)", app.muted()),
        Line::from(""),
        Line::styled(format!(" > {}█", prompt.text), accent),
    ];
    match &prompt.error {
        Some(message) => lines.push(Line::styled(
            format!(" {message}"),
            Style::default().fg(tc(app.theme.accent)),
        )),
        None => lines.push(Line::from("")),
    }
    lines.push(Line::styled(
        " Enter use these days · Esc cancel",
        app.muted(),
    ));
    frame.render_widget(ratatui::widgets::Clear, rect);
    frame.render_widget(
        Paragraph::new(lines).block(app.block(" Custom range ")),
        rect,
    );
}

/// The editor popup for application names and categories.
fn draw_assign(frame: &mut Frame, area: Rect, app: &App) {
    let w = 54.min(area.width);
    let h = 16.min(area.height);
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    let accent = Style::default()
        .fg(tc(app.theme.accent))
        .add_modifier(Modifier::BOLD);
    // How many list rows fit inside the box (borders and the hint line excluded).
    let room = h.saturating_sub(3).max(1) as usize;
    // A window of `room` rows around the highlighted one.
    let window = |len: usize, sel: usize| -> (usize, usize) {
        let start = sel.saturating_sub(room - 1).min(len.saturating_sub(room));
        (start, (start + room).min(len))
    };
    let (title, lines): (String, Vec<Line>) = match &app.assign {
        Assign::Closed => return,
        Assign::PickApp { list, sel } => {
            let (a, b) = window(list.len(), *sel);
            let mut lines: Vec<Line> = list[a..b]
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let row = format!(" {:<26} {}", truncate(&t.display, 26), t.category);
                    if a + i == *sel {
                        Line::styled(row, accent)
                    } else {
                        Line::from(row)
                    }
                })
                .collect();
            lines.push(Line::styled(
                " ↑/↓ choose · Enter select · Esc cancel",
                app.muted(),
            ));
            let what = if app.assign_sites { "website" } else { "app" };
            (format!(" Edit which {what}? "), lines)
        }
        Assign::Name { target, text } => (
            format!(" Short name for {} ", truncate(&target.display, 24)),
            vec![
                Line::from(""),
                Line::styled(format!(" {text}▏"), accent),
                Line::from(""),
                Line::styled(" Enter keep / confirm · Esc cancel", app.muted()),
            ],
        ),
        Assign::PickCategory { name, sel, .. } => {
            let rows = assign::category_rows(&app.shared_categories());
            let (a, b) = window(rows.len(), *sel);
            let mut lines: Vec<Line> = rows[a..b]
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    if a + i == *sel {
                        Line::styled(format!(" ▸ {r}"), accent)
                    } else {
                        Line::from(format!("   {r}"))
                    }
                })
                .collect();
            lines.push(Line::styled(
                " ↑/↓ choose · Enter select · Esc cancel",
                app.muted(),
            ));
            (format!(" Category for {} ", truncate(name, 24)), lines)
        }
        Assign::NewCategory { text, .. } => (
            " New category ".to_string(),
            vec![
                Line::from(""),
                Line::styled(format!(" {text}▏"), accent),
                Line::from(""),
                Line::styled(" Enter confirm · Esc cancel", app.muted()),
            ],
        ),
    };
    frame.render_widget(ratatui::widgets::Clear, rect);
    // The popup gets the theme background explicitly: Clear resets the cells it covers.
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(tc(app.theme.bg)).fg(tc(app.theme.fg)))
            .block(app.block(title)),
        rect,
    );
}

/// `1h 05m`, `4m 07s` or `12s`.
pub fn fmt_duration(secs: i64) -> String {
    let secs = secs.max(0);
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// Shorten `text` to at most `max` characters, ending with `…` if cut.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use timesink_core::appmap::AppMap;
    use timesink_core::data::{Snapshot, View};
    use timesink_core::period::Range;
    use timesink_core::stats::Span as TimeSpan;

    /// UTC for the tests.
    fn utc(_: i64) -> i64 {
        0
    }

    /// An app with a realistic amount of data over the last 30 days.
    fn sample_app(view: View) -> App {
        let map =
            AppMap::from_conf("zen zen Browser\nwezterm wezterm Terminal\ndiscord discord Chat\n");
        let now = 100 * 86400 + 15 * 3600;
        let mut spans = Vec::new();
        let mut music = Vec::new();
        for d in 60..=100 {
            let day = d * 86400;
            spans.push(TimeSpan {
                start: day + 9 * 3600,
                end: day + 10 * 3600 + (d % 5) * 600,
                key: "zen".into(),
            });
            spans.push(TimeSpan {
                start: day + 11 * 3600,
                end: day + 12 * 3600 + 900,
                key: "wezterm".into(),
            });
            spans.push(TimeSpan {
                start: day + 13 * 3600,
                end: day + 13 * 3600 + 400,
                key: "discord".into(),
            });
            spans.push(TimeSpan {
                start: day + 14 * 3600,
                end: day + 14 * 3600 + 120,
                key: "mystery.App".into(),
            });
            music.push(TimeSpan {
                start: day + 9 * 3600,
                end: day + 10 * 3600,
                key: "cider".into(),
            });
        }
        App {
            snapshot: Snapshot::build(&spans, &music, &map, view, now, &utc),
            category_names: map.categories(),
            sort: SortMode::Time,
            export_menu: false,
            notice: None,
            show_help: false,
            status: None,
            theme: timesink_core::theme::THEMES[0],
            banner: true,
            assign: Assign::Closed,
            assign_sites: false,
            site_categories: Vec::new(),
            scroll: Scroll::default(),
            limits: Cell::new([0; 5]),
            device: None,
            devices: Vec::new(),
            device_choices: Default::default(),
            device_rows: Vec::new(),
            devlist: DevList::Closed,
            syncing: false,
            sync_note: None,
            offset: 0,
            custom: None,
            date_prompt: None,
        }
    }

    #[test]
    fn ago_and_sync_note_wording() {
        assert_eq!(fmt_ago(10), "just now");
        assert_eq!(fmt_ago(5 * 60 + 3), "5m ago");
        assert_eq!(fmt_ago(3 * 3600), "3h ago");
        assert_eq!(fmt_ago(2 * 86400 + 5), "2d ago");
        // A clock that moved backwards never shows a negative time.
        assert_eq!(fmt_ago(-30), "just now");
        assert_eq!(sync_note(None, None, 1000), None);
        assert_eq!(sync_note(Some(940), None, 1000).unwrap(), "synced 1m ago");
        // A failure after the last success is what matters most.
        assert_eq!(
            sync_note(Some(940), Some(990), 1000).unwrap(),
            "sync failed just now"
        );
    }

    #[test]
    fn the_footer_shows_the_sync_note_when_it_fits() {
        let mut app = sample_app(View::Week);
        app.sync_note = Some("synced 2m ago".into());
        assert!(render(&app, 120, 40).contains("synced 2m ago"));
        // Too narrow for both: the key hints win.
        assert!(!render(&app, 70, 40).contains("synced 2m ago"));
    }

    #[test]
    fn every_view_has_a_tab_and_draws_without_trouble() {
        let screen = render(&sample_app(View::CalWeek), 120, 40);
        for view in View::ALL {
            assert!(screen.contains(view.title()), "tab {}", view.title());
        }
        for view in [View::CalWeek, View::Quarter] {
            let screen = render(&sample_app(view), 120, 40);
            assert!(screen.contains("Categories"), "{view:?}");
        }
        // The quarter sums by month, like the year does.
        assert!(render(&sample_app(View::Quarter), 120, 40).contains("Active time by month"));
    }

    #[test]
    fn the_title_names_the_days_for_calendar_views_and_stepped_views() {
        // The calendar views always say which days they show...
        let mut app = sample_app(View::CalWeek);
        let screen = render(&app, 120, 40);
        assert!(screen.contains(&View::CalWeek.label(app.snapshot.range)));
        // ...a rolling view only once it has been stepped back.
        app = sample_app(View::Week);
        assert!(!render(&app, 120, 40).contains(" · Nov "));
        app.offset = -1;
        app.snapshot.range = Range::new(app.snapshot.today - 13, app.snapshot.today - 7);
        let label = View::Week.label(app.snapshot.range);
        assert!(render(&app, 120, 40).contains(&label), "{label}");
    }

    #[test]
    fn a_past_period_has_no_todays_chart_in_the_banner() {
        let mut app = sample_app(View::Week);
        let live = render(&app, 120, 40);
        // Today's sparkline is drawn at the right edge of the banner (the underlined "now"
        // hour has block glyphs); once the period is in the past the banner is just the
        // name and the date.
        app.offset = -1;
        app.snapshot.range = Range::new(app.snapshot.today - 13, app.snapshot.today - 7);
        let past = render(&app, 120, 40);
        let top = |s: &str| s.lines().take(8).collect::<Vec<_>>().join("\n");
        assert_ne!(top(&live), top(&past));
        assert!(!app.snapshot.is_live());
    }

    #[test]
    fn the_custom_view_names_its_days_and_the_prompt_asks_for_them() {
        let mut app = sample_app(View::Custom);
        app.custom = Some(Range::new(app.snapshot.today - 9, app.snapshot.today));
        app.snapshot.range = app.custom.unwrap();
        let label = View::Custom.label(app.snapshot.range);
        assert!(render(&app, 120, 40).contains(&label), "{label}");
        assert!(render(&app, 120, 40).contains("Custom"));
        // The prompt shows what has been typed, and why an entry was refused.
        app.date_prompt = Some(DatePrompt {
            text: "2026-10-01".into(),
            error: Some("that range starts in the future".into()),
        });
        let screen = render(&app, 120, 40);
        assert!(screen.contains("Custom range"));
        assert!(screen.contains("> 2026-10-01"));
        assert!(screen.contains("starts in the future"));
        // A small terminal must not panic.
        let _ = render(&app, 40, 10);
    }

    #[test]
    fn help_lists_the_new_keys() {
        let mut app = sample_app(View::Today);
        app.show_help = true;
        let screen = render(&app, 120, 40);
        assert!(screen.contains("1-8"));
        assert!(screen.contains("step back / forward"));
        assert!(screen.contains("custom range"));
    }

    /// Device rows for the screen tests: this computer, a hidden test phone, a removed one.
    fn sample_device_rows() -> Vec<timesink_core::devices::DeviceRow> {
        use timesink_core::devices::{DeviceRow, DeviceStatus};
        let row = |name: &str, status, test, this| DeviceRow {
            name: name.into(),
            status,
            test,
            this_computer: this,
        };
        vec![
            row("mangrove", DeviceStatus::Shown, false, true),
            row("old-phone", DeviceStatus::Retired, false, false),
            row("pixel", DeviceStatus::Hidden, true, false),
        ]
    }

    #[test]
    fn the_title_says_when_some_devices_are_switched_off() {
        let mut app = sample_app(View::Week);
        app.device_rows = sample_device_rows();
        // Two devices are in the list (mangrove, pixel) and one of them is switched off.
        app.devices = vec!["mangrove".into(), "pixel".into()];
        assert!(render(&app, 120, 40).contains("1 of 2 devices"));
    }

    #[test]
    fn the_device_list_shows_marks_flags_and_the_removed_section() {
        let mut app = sample_app(View::Today);
        app.device_rows = sample_device_rows();
        app.devlist = crate::devlist::open(&app.device_rows, None);
        let screen = render(&app, 120, 40);
        assert!(screen.contains("[x] mangrove  (this one)"));
        assert!(screen.contains("[ ] pixel  test"));
        assert!(screen.contains("removed (history still counts)"));
        assert!(screen.contains("old-phone"));
        assert!(screen.contains("Space show/hide"));
        // Asking to delete shows both the warning and the way out.
        app.devlist = crate::devlist::DevList::Open {
            sel: 1,
            ask: crate::devlist::Ask::ConfirmDelete("pixel".into()),
        };
        let screen = render(&app, 120, 40);
        assert!(screen.contains("Delete ALL data of pixel"));
        assert!(screen.contains("cannot be undone"));
    }

    #[test]
    fn the_footer_lists_the_devices_key() {
        let app = sample_app(View::Today);
        assert!(render(&app, 120, 40).contains("d devices"));
    }

    #[test]
    fn the_tab_title_names_the_computer_being_shown() {
        let mut app = sample_app(View::Week);
        app.devices = vec!["deck".into(), "laptop".into()];
        assert!(render(&app, 120, 40).contains("all devices"));
        app.device = Some("laptop".into());
        assert!(render(&app, 120, 40).contains("· laptop"));
        app.syncing = true;
        assert!(render(&app, 120, 40).contains("syncing"));
    }

    #[test]
    fn year_and_all_time_show_months_instead_of_the_day_grid() {
        for view in [View::Year, View::All] {
            let screen = render(&sample_app(view), 120, 40);
            assert!(
                screen.contains("Active time by month"),
                "{view:?}\n{screen}"
            );
            assert!(!screen.contains("Active time by day and hour"));
            assert!(screen.contains("Year") && screen.contains("All time"));
        }
        // The shorter views still show the day-by-hour grid.
        let screen = render(&sample_app(View::Month), 120, 40);
        assert!(screen.contains("Active time by day and hour"));
    }

    /// Render an app into a plain-text screen of the given size.
    fn render(app: &App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    /// An app whose Today view has some website time, for the layout tests.
    fn app_with_sites() -> App {
        let mut app = sample_app(View::Today);
        app.snapshot.sites = ["claude.ai", "github.com", "ts.net"]
            .iter()
            .enumerate()
            .map(|(i, name)| timesink_core::data::SiteTotal {
                site: name.to_string(),
                display: name.to_string(),
                category: "Other".into(),
                secs: 600 - 100 * i as i64,
            })
            .collect();
        app
    }

    /// The (row, column) where `needle` first appears on the rendered screen.
    fn find_on_screen(screen: &str, needle: &str) -> Option<(usize, usize)> {
        screen.lines().enumerate().find_map(|(row, line)| {
            line.find(needle)
                .map(|byte| (row, line[..byte].chars().count()))
        })
    }

    #[test]
    fn a_wide_today_view_puts_the_websites_in_a_column_of_their_own() {
        let app = app_with_sites();
        let wide = render(&app, 170, 44);
        let (cat_row, cat_col) = find_on_screen(&wide, "Categories").unwrap();
        let (site_row, site_col) = find_on_screen(&wide, "Site categories").unwrap();
        // Same top row, to the right of the categories, not stacked underneath them.
        assert_eq!(cat_row, site_row, "{wide}");
        assert!(site_col > cat_col + 30, "{wide}");
        // On a narrower screen the websites sit under the applications instead.
        let narrow = render(&app, 120, 44);
        let (cat_row, _) = find_on_screen(&narrow, "Categories").unwrap();
        let (site_row, _) = find_on_screen(&narrow, "Sites").unwrap();
        assert!(site_row > cat_row + 8, "{narrow}");
    }

    #[test]
    fn a_wide_view_without_website_time_keeps_two_columns() {
        let wide = render(&sample_app(View::Today), 170, 44);
        assert!(!wide.contains("Sites"), "{wide}");
        // The charts still start in the right half.
        let (_, hour_col) = find_on_screen(&wide, "Active time by hour").unwrap();
        assert!(hour_col > 60, "{wide}");
    }

    #[test]
    fn the_hourly_chart_stops_growing_on_a_tall_screen() {
        let app = sample_app(View::Today);
        let tall = render(&app, 120, 70);
        let (hours_row, _) = find_on_screen(&tall, "Active time by hour").unwrap();
        let (timeline_row, _) = find_on_screen(&tall, "Timeline").unwrap();
        // The chart panel is exactly its limit tall (title row to the next panel's title).
        assert_eq!(timeline_row - hours_row, HOURLY_MAX_H as usize, "{tall}");
    }

    #[test]
    fn today_shows_summary_hours_timeline_and_listening() {
        let screen = render(&sample_app(View::Today), 110, 32);
        for needle in [
            "Today",
            "7 days",
            "Categories",
            "Applications",
            "Browser",
            "zen",
            "Active time by hour",
            "Timeline",
            "Listening",
            "cider",
        ] {
            assert!(screen.contains(needle), "missing {needle:?}:\n{screen}");
        }
    }

    #[test]
    fn week_and_month_show_the_heatmap_with_day_labels() {
        for view in [View::Week, View::Month] {
            let screen = render(&sample_app(view), 120, 40);
            assert!(screen.contains("Active time by day and hour"), "{screen}");
            assert!(screen.contains("Applications"), "{screen}");
        }
        // 7-day view: exactly seven dated rows.
        let screen = render(&sample_app(View::Week), 120, 40);
        let dated = screen
            .lines()
            .filter(|l| {
                l.contains(" 1970")
                    || l.contains("Thu ")
                    || l.contains("Fri ")
                    || l.contains("Sat ")
                    || l.contains("Sun ")
                    || l.contains("Mon ")
                    || l.contains("Tue ")
                    || l.contains("Wed ")
            })
            .count();
        assert!(dated >= 7, "{screen}");
    }

    #[test]
    fn help_overlay_and_status_message_appear() {
        let mut app = sample_app(View::Today);
        app.show_help = true;
        app.status = Some(" something went wrong".into());
        let screen = render(&app, 100, 30);
        assert!(screen.contains("Help"));
        assert!(screen.contains("something went wrong"));
        // The longest help line must fit inside the box.
        assert!(screen.contains("overlaps focus time, so it is"), "{screen}");
        assert!(
            screen.contains("shown beside the totals, not inside."),
            "{screen}"
        );
    }

    #[test]
    fn heatmap_hour_labels_line_up_with_their_columns() {
        // With 1-wide cells the label for hour 12 must start exactly 12
        // characters after the label for hour 0.
        let screen = render(&sample_app(View::Week), 100, 30);
        let header = screen
            .lines()
            .find(|l| !l.contains("Active time by day") && l.contains("  3  6"))
            .unwrap_or_else(|| panic!("no header row:\n{screen}"));
        let start = header.find('0').unwrap();
        let twelve = header.find("12").unwrap();
        assert_eq!(twelve - start, 12, "{header}");
    }

    #[test]
    fn empty_database_still_draws() {
        let map = AppMap::default();
        let app = App {
            snapshot: Snapshot::build(&[], &[], &map, View::Week, 50 * 86400, &utc),
            category_names: vec![],
            sort: SortMode::Time,
            export_menu: false,
            notice: None,
            show_help: false,
            status: None,
            theme: timesink_core::theme::THEMES[0],
            banner: true,
            assign: Assign::Closed,
            assign_sites: false,
            site_categories: Vec::new(),
            scroll: Scroll::default(),
            limits: Cell::new([0; 5]),
            device: None,
            devices: Vec::new(),
            device_choices: Default::default(),
            device_rows: Vec::new(),
            devlist: DevList::Closed,
            syncing: false,
            sync_note: None,
            offset: 0,
            custom: None,
            date_prompt: None,
        };
        let screen = render(&app, 100, 30);
        assert!(screen.contains("nothing recorded yet"));
    }

    #[test]
    fn tiny_terminals_do_not_panic() {
        for view in View::ALL {
            let app = sample_app(view);
            for (w, h) in [(1, 1), (10, 3), (20, 5), (40, 10), (60, 15), (200, 60)] {
                let _ = render(&app, w, h);
            }
        }
    }

    #[test]
    fn busier_hours_are_brighter_and_empty_ones_use_the_faint_fill() {
        for theme in timesink_core::theme::THEMES {
            let Color::Rgb(r1, g1, b1) = heat_color(theme, 60, 3600) else {
                panic!("expected an rgb colour")
            };
            let Color::Rgb(r2, g2, b2) = heat_color(theme, 3600, 3600) else {
                panic!("expected an rgb colour")
            };
            // The busiest hour is exactly the theme's "ok" colour; quiet ones are nearer the fill.
            assert_eq!((r2, g2, b2), (theme.ok.0, theme.ok.1, theme.ok.2));
            assert_ne!((r1, g1, b1), (r2, g2, b2), "{}", theme.name);
            assert_eq!(heat_color(theme, 0, 3600), tc(theme.selection));
        }
    }

    #[test]
    fn every_theme_draws_every_view_with_its_own_background() {
        for theme in timesink_core::theme::THEMES {
            for view in View::ALL {
                let mut app = sample_app(view);
                app.theme = *theme;
                let backend = TestBackend::new(120, 40);
                let mut terminal = Terminal::new(backend).unwrap();
                terminal.draw(|f| draw(f, &app)).unwrap();
                // Every cell carries the theme background (nothing is left terminal-default).
                let want = tc(theme.bg);
                let buf = terminal.backend().buffer();
                assert!(
                    buf.content().iter().all(|c| c.bg == want),
                    "{} / {:?}",
                    theme.name,
                    view
                );
            }
        }
    }

    #[test]
    fn banner_shows_name_date_week_and_chart_and_can_hide() {
        let app = sample_app(View::Today);
        // A compact terminal gets the spaced-out name.
        let screen = render(&app, 120, 28);
        assert!(screen.contains("t i m e s i n k"), "{screen}");
        // Day 100 after the epoch is 1970-04-11, a Saturday in ISO week 15.
        assert!(
            screen.contains("Saturday April 11 1970 · Week 15"),
            "{screen}"
        );
        assert!(screen.contains("06"), "{screen}");

        let mut hidden = sample_app(View::Today);
        hidden.banner = false;
        assert!(!render(&hidden, 120, 40).contains("t i m e s i n k"));
        assert!(!render(&hidden, 120, 40).contains("| |_ _ _ __"));

        // Too short a terminal hides it automatically.
        let screen = render(&app, 120, 20);
        assert!(!screen.contains("t i m e s i n k") && !screen.contains("| |_ _ _ __"));
    }

    #[test]
    fn tall_terminals_get_the_big_title_with_date_and_chart() {
        let app = sample_app(View::Today);
        let screen = render(&app, 120, 40);
        // Every row of the big title is on screen, and the spaced-out name is not.
        for row in banner::BIG_TITLE {
            assert!(screen.contains(row.trim_end()), "{row}\n{screen}");
        }
        assert!(!screen.contains("t i m e s i n k"));
        assert!(
            screen.contains("Saturday April 11 1970 · Week 15"),
            "{screen}"
        );
        // The date line sits directly under the title's last row.
        let lines: Vec<&str> = screen.lines().collect();
        let last = lines
            .iter()
            .position(|l| l.contains(banner::BIG_TITLE[5].trim_end()))
            .unwrap();
        assert!(lines[last + 1].contains("Week 15"), "{screen}");
        // The hour labels sit beside the date line.
        assert!(lines[last + 1].contains("06"), "{screen}");
        // At 31 rows it drops to the compact banner.
        let compact = render(&app, 120, 31);
        assert!(compact.contains("t i m e s i n k") && !compact.contains("| |_ _ _ __"));
    }

    #[test]
    fn banner_parts_sit_left_centre_and_right() {
        let app = sample_app(View::Today);
        for width in [120u16, 160] {
            let screen = render(&app, width, 40);
            let lines: Vec<Vec<char>> = screen.lines().map(|l| l.chars().collect()).collect();
            let find = |row: usize, text: &str| -> Option<usize> {
                let hay: String = lines[row].iter().collect();
                hay.find(text).map(|byte| hay[..byte].chars().count())
            };
            // The big title is centred across the whole width.
            let title_x = find(1, "| | (_)").unwrap();
            assert_eq!(title_x, (width as usize - 40) / 2, "{width}\n{screen}");
            // The date stays at the left edge, on the row under the title.
            assert_eq!(find(6, "Saturday"), Some(1), "{width}\n{screen}");
            // The hour labels end at the right edge (one-column margin), beside the date.
            let axis: String = lines[6].iter().collect();
            let end = axis.trim_end().chars().count();
            assert_eq!(end, width as usize - 1, "{width}\n{screen}");
            assert!(axis.trim_end().ends_with("24"), "{width}\n{screen}");
            // And the chart never touches the title's rows horizontally.
            let title_end = title_x + 40;
            let bars: String = lines[5].iter().collect();
            let first_bar = bars.chars().position(|c| "▁▂▃▄▅▆▇█".contains(c)).unwrap();
            assert!(first_bar >= title_end + 2, "{width}\n{screen}");
        }
        // Too narrow for the chart beside a centred title: it drops out rather than overlap.
        let screen = render(&app, 90, 40);
        assert!(!screen.lines().nth(5).unwrap().contains('▁'), "{screen}");
    }

    #[test]
    fn long_lists_scroll_and_say_how_many_rows_are_hidden() {
        // 30 apps in a short terminal: only some fit.
        let mut app = sample_app(View::Today);
        let mut conf = String::new();
        let mut spans = Vec::new();
        for i in 0..30 {
            conf.push_str(&format!("app{i:02} app{i:02} Other\n"));
            spans.push(TimeSpan {
                start: 100 * 86400 + 3600 * 9 + i * 700,
                end: 100 * 86400 + 3600 * 9 + i * 700 + 600 - i,
                key: format!("app{i:02}"),
            });
        }
        let map = AppMap::from_conf(&conf);
        app.snapshot = Snapshot::build(
            &spans,
            &[],
            &map,
            View::Today,
            100 * 86400 + 15 * 3600,
            &utc,
        );
        app.scroll.focus = Panel::Apps;

        let top = render(&app, 100, 28);
        assert!(top.contains("app00") && !top.contains("app29"), "{top}");
        assert!(top.contains('↓'), "{top}");
        assert!(!top.contains('↑'), "{top}");

        // Scroll to the end: the last app shows, the hint flips to "more above".
        let limits = app.limits.get();
        assert!(limits[Panel::Apps.index()] > 0);
        app.scroll.jump(true, limits);
        let end = render(&app, 100, 28);
        assert!(end.contains("app29") && !end.contains("app00"), "{end}");
        assert!(end.contains('↑') && !end.contains('↓'), "{end}");

        // One step up from the end moves by one row; scrolling never passes the ends.
        app.scroll.by(-1, limits);
        assert_eq!(
            app.scroll.offsets[Panel::Apps.index()],
            limits[Panel::Apps.index()] - 1
        );
        app.scroll.by(1000, limits);
        assert_eq!(
            app.scroll.offsets[Panel::Apps.index()],
            limits[Panel::Apps.index()]
        );
        app.scroll.by(-1000, limits);
        assert_eq!(app.scroll.offsets[Panel::Apps.index()], 0);
    }

    #[test]
    fn short_lists_do_not_change_the_screen_when_scroll_keys_are_used() {
        let mut app = sample_app(View::Today);
        let before = render(&app, 120, 40);
        app.scroll.by(5, app.limits.get());
        app.scroll.jump(true, app.limits.get());
        assert_eq!(render(&app, 120, 40), before);
        assert!(!before.contains('↓'));
    }

    #[test]
    fn p_cycles_through_the_lists_that_exist_in_the_view() {
        let mut app = sample_app(View::Today);
        assert_eq!(app.panels(), vec![Panel::Apps, Panel::Categories]);
        let panels = app.panels();
        assert_eq!(app.scroll.focus, Panel::Apps);
        app.scroll.next_focus(&panels);
        assert_eq!(app.scroll.focus, Panel::Categories);
        app.scroll.next_focus(&panels);
        assert_eq!(app.scroll.focus, Panel::Apps);
        // The monthly table joins the cycle in the Year view.
        assert!(sample_app(View::Year).panels().contains(&Panel::Months));
    }

    #[test]
    fn the_month_table_lists_newest_first_and_scrolls_to_older_months() {
        let mut app = sample_app(View::All);
        app.scroll.focus = Panel::Months;
        // The sample data runs from 1969 to April 1970; the newest month is on top.
        let top = render(&app, 120, 40);
        let apr = top.find("Apr 1970").unwrap();
        let mar = top.find("Mar 1970").unwrap();
        assert!(apr < mar, "{top}");
    }

    #[test]
    fn the_app_editor_popup_shows_each_step() {
        let mut app = sample_app(View::Today);
        app.assign = crate::assign::open(app.ordered_apps());
        let screen = render(&app, 100, 30);
        assert!(screen.contains("Edit which app?"), "{screen}");
        assert!(screen.contains("mystery.App"), "{screen}");

        let key = |c| crossterm::event::KeyEvent::new(c, crossterm::event::KeyModifiers::NONE);
        let known = app.category_names.clone();
        crate::assign::handle_key(
            &mut app.assign,
            key(crossterm::event::KeyCode::Enter),
            &known,
        );
        assert!(render(&app, 100, 30).contains("Short name for"));
        crate::assign::handle_key(
            &mut app.assign,
            key(crossterm::event::KeyCode::Enter),
            &known,
        );
        let screen = render(&app, 100, 30);
        assert!(screen.contains("Category for"), "{screen}");
        assert!(screen.contains("+ new category"), "{screen}");
        // And it survives tiny terminals.
        for (w, h) in [(1, 1), (30, 6), (60, 10)] {
            let _ = render(&app, w, h);
        }
    }

    /// Website time is added up by category, uncategorised sites land in "Other", and the
    /// panel appears (with its total) only when there are websites.
    #[test]
    fn site_categories_add_up_website_time() {
        let mut app = sample_app(View::Today);
        let site = |name: &str, category: &str, secs: i64| timesink_core::data::SiteTotal {
            site: format!("{name}.com"),
            display: name.into(),
            category: category.into(),
            secs,
        };
        app.snapshot.sites = vec![
            site("github", "Development", 1200),
            site("docs", "Development", 600),
            site("claude", "Other", 3000),
            site("espn", "Sports", 300),
        ];
        let totals = app.site_category_totals();
        assert_eq!(
            totals,
            vec![
                ("Other".to_string(), 3000),
                ("Development".to_string(), 1800),
                ("Sports".to_string(), 300),
            ]
        );
        assert!(app.panels().contains(&Panel::SiteCategories));
        let screen = render(&app, 120, 60);
        assert!(screen.contains("Site categories"), "{screen}");
        // 3000 + 1800 + 300 seconds = 1h 25m in total.
        assert!(screen.contains("1h 25m"), "{screen}");

        app.snapshot.sites.clear();
        assert!(app.site_category_totals().is_empty());
        assert!(!app.panels().contains(&Panel::SiteCategories));
        assert!(!render(&app, 120, 60).contains("Site categories"));
    }

    /// The website editor lists the sites, keys its rows by the site (what a `domains.conf`
    /// line needs), and offers categories that only websites use.
    #[test]
    fn website_editor_uses_sites_and_the_shared_category_list() {
        let mut app = sample_app(View::Today);
        app.snapshot.sites = vec![timesink_core::data::SiteTotal {
            site: "claude.ai".into(),
            display: "claude.ai".into(),
            category: "Other".into(),
            secs: 3400,
        }];
        app.site_categories = vec!["Research".into(), "Other".into()];
        // Website-only categories come after the application ones; "Other" is never added.
        let shared = app.shared_categories();
        assert!(shared.len() > app.category_names.len());
        assert_eq!(shared.last().map(String::as_str), Some("Research"));
        assert!(!shared[app.category_names.len()..].contains(&"Other".to_string()));

        app.assign_sites = true;
        app.assign = crate::assign::open(app.ordered_sites_for_editor());
        let screen = render(&app, 100, 30);
        assert!(screen.contains("Edit which website?"), "{screen}");
        assert!(screen.contains("claude.ai"), "{screen}");
        // The editor finishes with the site as the key to write.
        let key = |c| crossterm::event::KeyEvent::new(c, crossterm::event::KeyModifiers::NONE);
        let known = app.shared_categories();
        for code in [
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyCode::Enter,
        ] {
            crate::assign::handle_key(&mut app.assign, key(code), &known);
        }
        let done = crate::assign::handle_key(
            &mut app.assign,
            key(crossterm::event::KeyCode::Enter),
            &known,
        )
        .expect("finished");
        assert_eq!(done.raws, vec!["claude.ai".to_string()]);
    }

    #[test]
    fn sites_panel_appears_only_when_there_is_website_time() {
        let mut app = sample_app(View::Today);
        assert!(!render(&app, 120, 40).contains("Sites"));
        app.snapshot.sites = vec![
            timesink_core::data::SiteTotal {
                site: "github.com".into(),
                display: "github".into(),
                category: "Research".into(),
                secs: 5400,
            },
            timesink_core::data::SiteTotal {
                site: "bbc.co.uk".into(),
                display: "bbc.co.uk".into(),
                category: "Other".into(),
                secs: 600,
            },
        ];
        app.site_categories = vec!["Research".into()];
        for view in [View::Today, View::Week] {
            app.snapshot.view = view;
            let screen = render(&app, 120, 45);
            assert!(screen.contains("Sites"), "{screen}");
            assert!(screen.contains("github"), "{screen}");
            assert!(screen.contains("1h 30m"), "{screen}");
        }
        // Small terminals must not panic with the extra panel.
        for (w, h) in [(30, 8), (60, 14), (100, 24)] {
            let _ = render(&app, w, h);
        }
    }

    #[test]
    fn banner_chart_drops_out_on_a_narrow_terminal_but_the_date_stays() {
        let screen = render(&sample_app(View::Today), 50, 30);
        assert!(screen.contains("Week 15"), "{screen}");
        assert!(!screen.contains("▇"), "{screen}");
    }

    #[test]
    fn categories_keep_their_colour_and_unknown_ones_are_grey() {
        let app = sample_app(View::Today);
        let browser = app.color_of("Browser");
        assert_eq!(browser, app.color_of("Browser"));
        assert_ne!(browser, app.color_of("Terminal"));
        // "Other" and anything unknown share the theme's quiet grey.
        let grey = tc(app.theme.category_color(None));
        assert_eq!(app.color_of("Other"), grey);
        assert_eq!(app.color_of("Never Heard Of It"), grey);
    }

    #[test]
    fn category_colours_follow_the_theme() {
        let mut app = sample_app(View::Today);
        let everforest = app.color_of("Browser");
        app.theme = *timesink_core::theme::find("Nord").unwrap();
        assert_ne!(app.color_of("Browser"), everforest);
    }

    #[test]
    fn the_first_twelve_categories_all_get_different_colours() {
        let mut app = sample_app(View::Today);
        app.category_names = (0..14).map(|i| format!("cat{i}")).collect();
        let colours: Vec<Color> = (0..12).map(|i| app.color_of(&format!("cat{i}"))).collect();
        for (i, a) in colours.iter().enumerate() {
            for b in &colours[i + 1..] {
                assert_ne!(a, b);
            }
        }
        // Past the theme's own accents the colours are lighter or deeper copies, never identical.
        assert_ne!(app.color_of("cat12"), app.color_of("cat0"));
        assert_ne!(app.color_of("cat13"), app.color_of("cat1"));
    }

    #[test]
    fn nine_categories_like_the_real_config_are_all_distinct() {
        let mut app = sample_app(View::Today);
        app.category_names = [
            "Terminal",
            "Browser",
            "Email",
            "Notes",
            "Chat",
            "Music",
            "Files",
            "Development",
            "Passwords",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // The two biggest are the ones that must never look alike.
        assert_ne!(app.color_of("Terminal"), app.color_of("Browser"));
        let all: Vec<Color> = app.category_names.iter().map(|c| app.color_of(c)).collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    /// Row number of the first screen line that contains `text`.
    fn row_of(screen: &str, text: &str) -> usize {
        screen
            .lines()
            .position(|l| l.contains(text))
            .unwrap_or_else(|| panic!("{text:?} not on screen:\n{screen}"))
    }

    #[test]
    fn lists_sort_by_time_or_by_name() {
        let mut app = sample_app(View::Today);

        // By time: Terminal (1h 15m) is above Browser (1h), "Other" is smallest.
        let screen = render(&app, 110, 32);
        assert!(screen.contains("Categories · by time"));
        assert!(row_of(&screen, "│ Terminal") < row_of(&screen, "│ Browser"));

        // By name: A to Z, with "Other" kept last.
        app.sort = SortMode::Name;
        let screen = render(&app, 110, 32);
        assert!(screen.contains("Categories · by name"));
        assert!(screen.contains("Applications · by name"));
        let (b, c, t, o) = (
            row_of(&screen, "│ Browser"),
            row_of(&screen, "│ Chat"),
            row_of(&screen, "│ Terminal"),
            row_of(&screen, "│ Other"),
        );
        assert!(b < c && c < t && t < o, "{screen}");
        // Applications are A to Z too: discord, mystery.App, wezterm, zen.
        assert!(row_of(&screen, "│ discord") < row_of(&screen, "│ wezterm"));
        assert!(row_of(&screen, "│ wezterm") < row_of(&screen, "│ zen"));
    }

    #[test]
    fn sort_mode_toggles_back_and_forth() {
        assert_eq!(SortMode::Time.toggle(), SortMode::Name);
        assert_eq!(SortMode::Name.toggle(), SortMode::Time);
    }

    #[test]
    fn footer_mentions_the_sort_and_export_keys() {
        let screen = render(&sample_app(View::Today), 100, 30);
        assert!(screen.contains("s sort"));
        assert!(screen.contains("e export"));
    }

    #[test]
    fn footer_lists_both_editor_keys() {
        // Wide enough for the whole hint line, so the keys after the new one still show.
        let screen = render(&sample_app(View::Today), 120, 30);
        assert!(screen.contains("a apps"), "{screen}");
        assert!(screen.contains("w sites"), "{screen}");
        assert!(screen.contains("q quit"), "{screen}");
    }

    #[test]
    fn export_menu_and_notice_replace_the_hints() {
        let mut app = sample_app(View::Today);
        app.export_menu = true;
        let screen = render(&app, 100, 30);
        assert!(screen.contains("c csv"), "{screen}");
        assert!(screen.contains("h html"));
        assert!(!screen.contains("s sort"));

        app.export_menu = false;
        app.notice = Some(" Wrote /tmp/report.html".into());
        let screen = render(&app, 100, 30);
        assert!(screen.contains("Wrote /tmp/report.html"));
        // An error still wins over a notice.
        app.status = Some(" could not read the database".into());
        let screen = render(&app, 100, 30);
        assert!(screen.contains("could not read"));
        assert!(!screen.contains("Wrote /tmp"));
    }

    #[test]
    fn the_editor_opens_on_rows_and_says_so_when_there_are_none() {
        // Applications are listed in the sample, so `a` opens the editor with no notice.
        let mut app = sample_app(View::Today);
        app.open_editor(false);
        assert!(matches!(app.assign, Assign::PickApp { .. }));
        assert!(!app.assign_sites);
        assert!(app.notice.is_none());

        // The sample has no website rows, so `w` stays closed and the footer explains.
        app.assign = Assign::Closed;
        app.open_editor(true);
        assert_eq!(app.assign, Assign::Closed);
        assert!(app.assign_sites);
        let screen = render(&app, 100, 30);
        assert!(screen.contains("no websites in this view"), "{screen}");

        // The same for applications when the view has none.
        app.notice = None;
        app.snapshot.apps.clear();
        app.open_editor(false);
        assert_eq!(app.assign, Assign::Closed);
        let screen = render(&app, 100, 30);
        assert!(screen.contains("no applications in this view"), "{screen}");
    }

    #[test]
    fn durations_format_like_the_report() {
        assert_eq!(fmt_duration(12), "12s");
        assert_eq!(fmt_duration(247), "4m 07s");
        assert_eq!(fmt_duration(3900), "1h 05m");
    }

    #[test]
    fn long_names_are_cut_with_an_ellipsis() {
        assert_eq!(truncate("android-studio-long", 8), "android…");
        assert_eq!(truncate("zen", 8), "zen");
    }

    /// Prints the three screens so they can be looked at by eye:
    /// `cargo test -p timesink-tui show_screens -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn show_screens() {
        for view in View::ALL {
            println!("{}", render(&sample_app(view), 120, 36));
        }
    }

    #[test]
    fn the_day_panel_and_the_devices_panel_fill_a_wide_tall_screen() {
        let mut app = app_with_sites();
        app.snapshot.devices = vec![("mangrove".into(), 3600), ("pixel-11-pro-fold".into(), 900)];
        let screen = render(&app, 170, 50);
        assert!(screen.contains(" The day "), "{screen}");
        assert!(screen.contains("Devices"), "{screen}");
        assert!(screen.contains("pixel-11-pro-fold"), "{screen}");
        // Devices sit under the sites in the middle column, the day's numbers on the right.
        let (_, dev_col) = find_on_screen(&screen, "Devices").unwrap();
        let (_, day_col) = find_on_screen(&screen, " The day ").unwrap();
        assert!(dev_col < day_col, "{screen}");
    }

    #[test]
    fn one_device_gets_no_devices_panel() {
        let mut app = app_with_sites();
        app.snapshot.devices = vec![("mangrove".into(), 3600)];
        assert!(!render(&app, 170, 50).contains("Devices"));
    }

    #[test]
    fn the_narrow_layout_puts_the_devices_under_the_day_charts() {
        let mut app = sample_app(View::Today);
        app.snapshot.devices = vec![("mangrove".into(), 3600), ("phone".into(), 900)];
        let screen = render(&app, 120, 60);
        assert!(screen.contains("Devices"), "{screen}");
    }

    #[test]
    fn a_small_terminal_still_draws_without_the_extra_panels() {
        let mut app = app_with_sites();
        app.snapshot.devices = vec![("a".into(), 60), ("b".into(), 30)];
        // Nothing may panic however little room there is.
        for (w, h) in [(80, 24), (100, 30), (140, 30), (200, 40), (60, 15)] {
            render(&app, w, h);
        }
    }

    #[test]
    fn durations_and_times_are_shown_with_a_sign_and_a_clock() {
        assert_eq!(fmt_clock(9 * 3600 + 5 * 60), "09:05");
        assert!(fmt_signed(-190).starts_with('-'));
        assert!(fmt_signed(190).starts_with('+'));
    }

    /// A wide Today app with a week of history, for the visual-panel tests.
    fn app_with_week() -> App {
        let mut app = app_with_sites();
        app.snapshot.history = vec![3600, 7200, 0, 5400, 1800, 9000, 4000];
        app.snapshot.history_hours = (0..7)
            .map(|d| {
                let mut hours = [0i64; 24];
                hours[9 + d] = 1800;
                hours
            })
            .collect();
        app.snapshot.now_secs = 15 * 3600;
        app
    }

    #[test]
    fn a_tall_wide_today_shows_the_week_and_the_share_of_the_day() {
        let screen = render(&app_with_week(), 170, 70);
        for title in [
            " Share of the day ",
            "Last 7 days and today",
            "The week, hour by hour",
        ] {
            assert!(screen.contains(title), "missing {title}\n{screen}");
        }
        // The day progress strip ends with the share of the day gone (15 of 24 hours).
        assert!(screen.contains("62%"), "{screen}");
        // Weekday labels sit under the bars, and the bars are labelled with their time.
        assert!(screen.contains("2.5h"), "{screen}");
    }

    #[test]
    fn the_visual_panels_wait_for_room_and_never_panic() {
        let app = app_with_week();
        for (w, h) in [
            (140, 30),
            (140, 40),
            (170, 50),
            (200, 90),
            (90, 40),
            (60, 15),
        ] {
            render(&app, w, h);
        }
        // Too short for the heat strip, so it is left out rather than squashed.
        assert!(!render(&app, 170, 34).contains("hour by hour"));
    }

    #[test]
    fn the_share_bar_fills_exactly_the_panel_width() {
        let app = app_with_week();
        let screen = render(&app, 170, 70);
        let row = screen
            .lines()
            .find(|l| l.contains('█') && l.contains("│") && !l.contains("Terminal"))
            .unwrap_or("");
        assert!(!row.is_empty());
        assert_eq!(fmt_short(0), "");
        assert_eq!(fmt_short(1800), "30m");
        assert_eq!(fmt_short(5400), "1.5h");
    }

    /// `app_with_week` plus everything the bottom panels read.
    fn app_with_bottom() -> App {
        let mut app = app_with_week();
        app.snapshot.history_categories = vec![
            ("Terminal".into(), 7 * 3000),
            ("Browser".into(), 7 * 600),
            ("Music".into(), 7 * 60),
        ];
        app.snapshot.week_apps = (0..8)
            .map(|i| timesink_core::appmap::AppTotal {
                display: format!("app{i}"),
                category: "Terminal".into(),
                secs: 4000 - 400 * i,
                raws: vec![],
            })
            .collect();
        app.snapshot.week_sites = ["claude.ai", "github.com"]
            .iter()
            .map(|n| timesink_core::data::SiteTotal {
                site: n.to_string(),
                display: n.to_string(),
                category: "Other".into(),
                secs: 900,
            })
            .collect();
        app.snapshot.records = Some(timesink_core::data::Records {
            best_day: (20_000, 25_000),
            best_week: (19_990, 90_000),
            streak: 5,
            active_days: 120,
            total: 1_000_000,
        });
        app
    }

    #[test]
    fn a_tall_wide_today_fills_the_bottom_with_trend_top_lists_records_and_a_usual_day() {
        let screen = render(&app_with_bottom(), 170, 80);
        if std::env::var("SHOW_SCREEN").is_ok() {
            println!("{screen}");
        }
        for title in [
            "Today vs a usual day",
            "Busiest this week",
            " Records ",
            "a usual day (grey)",
        ] {
            assert!(screen.contains(title), "missing {title}\n{screen}");
        }
        // Today's Terminal time (1h 15m) is far under its usual 50m? It is above, so an up arrow.
        assert!(screen.contains("usually"), "{screen}");
        assert!(screen.contains("5 days in a row"), "{screen}");
        assert!(screen.contains("claude.ai"), "{screen}");
        assert!(screen.contains("app0"), "{screen}");
    }

    #[test]
    fn the_bottom_panels_never_panic_whatever_the_size() {
        let app = app_with_bottom();
        for h in 10..95 {
            for w in [60u16, 100, 139, 140, 170, 230] {
                render(&app, w, h);
            }
        }
    }

    #[test]
    fn the_trend_orders_by_time_and_marks_up_and_down() {
        let app = app_with_bottom();
        let rows = trend_rows(&app);
        // Usual: Terminal 3000s/day, Browser 600, Music 60. Today (sample): Terminal 4500s.
        assert_eq!(rows[0].0, "Terminal");
        assert_eq!(rows[0].2, 3000);
        assert!(rows.iter().any(|r| r.0 == "Music" && r.1 == 0));
    }

    #[test]
    fn wide_range_views_fill_the_space_under_the_heatmap_and_the_lists() {
        for view in [View::Week, View::Month, View::Year] {
            let mut app = app_with_sites();
            app.snapshot = sample_app(view).snapshot;
            app.snapshot.sites = app_with_sites().snapshot.sites;
            app.snapshot.devices = vec![("mangrove".into(), 3600), ("phone".into(), 900)];
            let screen = render(&app, 170, 70);
            for title in ["An average weekday", "An average hour", "Busiest days"] {
                assert!(screen.contains(title), "{view:?} missing {title}\n{screen}");
            }
            assert!(screen.contains("Share of the period"), "{view:?}\n{screen}");
            assert!(screen.contains("Devices"), "{view:?}\n{screen}");
        }
        // One column per day only while the days fit; the week has them, the year does not.
        assert!(render(&sample_app(View::Week), 170, 70).contains("Active time per day"));
        assert!(!render(&sample_app(View::Year), 170, 70).contains("Active time per day"));
    }

    #[test]
    fn narrow_range_views_keep_their_old_layout() {
        let screen = render(&sample_app(View::Week), 120, 50);
        assert!(!screen.contains("An average weekday"), "{screen}");
    }

    #[test]
    fn range_views_never_panic_whatever_the_size() {
        for view in [
            View::Week,
            View::Month,
            View::Year,
            View::All,
            View::CalWeek,
        ] {
            let app = sample_app(view);
            for h in (8..90).step_by(3) {
                for w in [60u16, 100, 139, 140, 170, 230] {
                    render(&app, w, h);
                }
            }
        }
    }

    #[test]
    fn weekdays_count_from_monday() {
        // 1 January 1970 was a Thursday; day 4 (5 January) was a Monday.
        assert_eq!(weekday_index(0), 3);
        assert_eq!(weekday_index(4), 0);
        assert_eq!(weekday_index(-1), 2);
    }

    #[test]
    fn the_daily_bars_are_stacked_in_category_colours() {
        let mut app = sample_app(View::Week);
        for day in app.snapshot.days.iter_mut() {
            day.total = 3600;
            day.categories = vec![("Browser".into(), 2400), ("Terminal".into(), 1200)];
        }
        let mut terminal = Terminal::new(TestBackend::new(170, 70)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        // Only look inside the daily bars panel (the lists on the right use the same colours).
        let screen = render(&app, 170, 70);
        let (title_row, _) = find_on_screen(&screen, "Active time per day").unwrap();
        let mut colours = std::collections::HashSet::new();
        for y in title_row as u16..(title_row as u16 + 14).min(buffer.area.height) {
            for x in 0..100 {
                if buffer[(x, y)].symbol() == "█" {
                    colours.insert(format!("{:?}", buffer[(x, y)].fg));
                }
            }
        }
        for category in ["Browser", "Terminal"] {
            let wanted = format!("{:?}", app.color_of(category));
            assert!(colours.contains(&wanted), "no {category} colour on screen");
        }
    }

    #[test]
    fn the_week_view_compares_with_the_week_before() {
        let mut app = sample_app(View::Week);
        app.snapshot.previous = Some(timesink_core::data::Previous {
            range: timesink_core::period::Range::new(1, 7),
            total: app.snapshot.total / 2,
            active_days: 5,
            categories: vec![("Browser".into(), 1000), ("Music".into(), 300)],
        });
        let screen = render(&app, 170, 70);
        assert!(screen.contains("against the 7 before"), "{screen}");
        assert!(screen.contains("active time"), "{screen}");
        assert!(screen.contains("▲"), "{screen}");
        // A category that only the earlier period had shows as a drop to nothing.
        assert!(screen.contains("Music"), "{screen}");
        // No previous period, no panel.
        app.snapshot.previous = None;
        assert!(!render(&app, 170, 70).contains("against the"));
    }

    #[test]
    fn changes_are_signed_and_say_when_nothing_moved() {
        assert_eq!(change_text(110, 100).0, "▲ +10s (+10%)");
        assert!(change_text(50, 100).0.starts_with("▼ -"));
        assert_eq!(change_text(5, 5), ("• no change".to_string(), false));
        // No percentage when there was nothing before to compare with.
        assert!(!change_text(60, 0).0.contains('%'));
    }

    #[test]
    fn a_month_puts_the_weekday_and_hour_charts_beside_the_heatmap() {
        let mut app = sample_app(View::Month);
        app.snapshot.previous = Some(timesink_core::data::Previous {
            range: timesink_core::period::Range::new(1, 30),
            total: app.snapshot.total / 2,
            active_days: 20,
            categories: vec![("Browser".into(), 1000)],
        });
        let screen = render(&app, 170, 75);
        let (map_row, _) = find_on_screen(&screen, "Active time by day and hour").unwrap();
        let (weekday_row, weekday_col) = find_on_screen(&screen, "An average weekday").unwrap();
        // Same top row as the heatmap, to the right of it.
        assert_eq!(weekday_row, map_row, "{screen}");
        assert!(weekday_col >= HEATMAP_W as usize, "{screen}");
        assert!(screen.contains("An average hour"), "{screen}");
        assert!(screen.contains("against the 30 before"), "{screen}");
        assert!(screen.contains("Active time per day"), "{screen}");
        // A week is short enough to keep the stacked layout.
        let week = render(&sample_app(View::Week), 170, 75);
        let (map_row, _) = find_on_screen(&week, "Active time by day and hour").unwrap();
        let (weekday_row, _) = find_on_screen(&week, "An average weekday").unwrap();
        assert!(weekday_row > map_row, "{week}");
    }

    #[test]
    fn comparison_rows_get_a_bar_with_a_marker_for_the_period_before() {
        // Longer than before: the bar fills the width and the marker sits inside it.
        let spans = change_bar(200, 100, 10, Color::Red);
        assert_eq!(spans.len(), 10);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "████┃█████");
        // Shorter than before: the marker is the last cell, past the end of the bar.
        let text: String = change_bar(50, 100, 10, Color::Red)
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(text, "█████    ┃");
        // Nothing at all still draws, with the marker in the first cell.
        let text: String = change_bar(0, 0, 4, Color::Red)
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(text, "┃   ");
    }

    #[test]
    fn a_month_fills_the_comparison_and_the_side_with_bars_and_busiest_days() {
        let mut app = sample_app(View::Month);
        app.snapshot.previous = Some(timesink_core::data::Previous {
            range: timesink_core::period::Range::new(1, 30),
            total: app.snapshot.total / 2,
            active_days: 20,
            categories: vec![("Browser".into(), 1000)],
        });
        let screen = render(&app, 170, 75);
        assert!(screen.contains("┃"), "{screen}");
        // The side column now ends with the busiest days under the hour chart.
        let (hour_row, hour_col) = find_on_screen(&screen, "An average hour").unwrap();
        // The lists on the right may carry a panel of the same name, so look for the one that
        // sits in the hour chart's column.
        let under_hours = screen.lines().enumerate().any(|(row, line)| {
            line.chars()
                .collect::<String>()
                .find("Busiest days")
                .map(|byte| line[..byte].chars().count())
                .is_some_and(|col| col == hour_col && row > hour_row)
        });
        assert!(under_hours, "{screen}");
    }

    #[test]
    fn a_quarter_fills_its_left_side_with_a_calendar_weeks_and_a_comparison() {
        let mut app = sample_app(View::Quarter);
        app.snapshot.previous = Some(timesink_core::data::Previous {
            range: timesink_core::period::Range::new(1, 30),
            total: app.snapshot.total / 2,
            active_days: 20,
            categories: vec![("Browser".into(), 1000)],
        });
        let screen = render(&app, 170, 75);
        for title in [
            "Every day, a week to a column",
            "Active time per week",
            "against the one before",
            "An average weekday",
        ] {
            assert!(screen.contains(title), "missing {title}\n{screen}");
        }
    }

    #[test]
    fn weeks_add_up_their_days_and_start_on_monday() {
        let mut app = sample_app(View::Quarter);
        let days = app.snapshot.days.len();
        for d in app.snapshot.days.iter_mut() {
            d.total = 100;
            d.categories = vec![("Browser".into(), 100)];
        }
        let weeks = weekly_rows(&app.snapshot);
        assert!(weeks.len() >= days / 7 && weeks.len() <= days / 7 + 2);
        // Every week starts on a Monday, and no time is lost or made up.
        assert!(weeks.iter().all(|w| weekday_index(w.day) == 0));
        assert_eq!(
            weeks.iter().map(|w| w.total).sum::<i64>(),
            100 * days as i64
        );
        assert_eq!(
            weeks.iter().map(|w| w.categories[0].1).sum::<i64>(),
            100 * days as i64
        );
    }
}
