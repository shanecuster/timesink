//! The documents that are synced to CouchDB: one per computer per day.
//!
//! Each computer only ever writes its own documents, so two computers can never edit the
//! same document and CouchDB conflicts cannot happen. A document holds that day's rows:
//!
//! ```json
//! { "_id": "day:mangrove:2026-11-10", "type": "day", "device": "mangrove",
//!   "day": "2026-11-10", "schema": 1,
//!   "intervals": [[start, end, "app_class", "workspace"], ...],
//!   "listening": [[start, end, "player"], ...],
//!   "domains":   [[start, end, "github.com"], ...] }
//! ```
//!
//! Window titles are deliberately NOT part of a document: they never leave the computer
//! that recorded them. Days are UTC days, and a row belongs to the day it started in.

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

/// Seconds in a day (days are UTC).
pub const DAY_SECS: i64 = 86_400;

/// The version of the document layout, so a later change can be told apart.
pub const DOC_SCHEMA: i64 = 1;

/// One day's rows from one computer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DayRows {
    /// Focus rows: (start, end, application class, workspace).
    pub intervals: Vec<(i64, i64, String, String)>,
    /// Listening rows: (start, end, player).
    pub listening: Vec<(i64, i64, String)>,
    /// Website rows: (start, end, site).
    pub domains: Vec<(i64, i64, String)>,
}

impl DayRows {
    /// True when there is nothing to upload for the day.
    pub fn is_empty(&self) -> bool {
        self.intervals.is_empty() && self.listening.is_empty() && self.domains.is_empty()
    }
}

/// The UTC day number (days since 1970-01-01) a timestamp falls in.
pub fn day_of(ts: i64) -> i64 {
    ts.div_euclid(DAY_SECS)
}

/// The calendar date of a day number as (year, month, day). Uses the standard
/// "civil from days" arithmetic, so no date library is needed here.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (year + i64::from(month <= 2), month, day)
}

/// The day number of a calendar date (the reverse of `civil_from_days`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A day number written as `YYYY-MM-DD`.
pub fn day_string(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Read a `YYYY-MM-DD` date back into a day number.
pub fn parse_day_string(text: &str) -> Option<i64> {
    let mut parts = text.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let day = days_from_civil(y, m, d);
    // Reject dates like 2026-02-31 that do not round-trip.
    (day_string(day) == format!("{y:04}-{m:02}-{d:02}")).then_some(day)
}

/// The CouchDB document id for a computer's day: `day:<device>:<YYYY-MM-DD>`.
pub fn doc_id(device: &str, day: i64) -> String {
    format!("day:{device}:{}", day_string(day))
}

/// Split a document id back into (device, day). `None` for ids that are not day documents.
pub fn parse_doc_id(id: &str) -> Option<(String, i64)> {
    let rest = id.strip_prefix("day:")?;
    // The date is the last part, so a device name containing ':' still works.
    let (device, date) = rest.rsplit_once(':')?;
    if device.is_empty() {
        return None;
    }
    Some((device.to_string(), parse_day_string(date)?))
}

/// A computer's own lists of friendly names, shared through CouchDB: its `apps.conf`
/// and the site lines of its `domains.conf`.
///
/// Like day documents, each computer writes only its own (`conf:<device>`), so there are
/// no conflicts. Every computer merges all of them (see `AppMap::from_layers`): for the
/// same app, the list changed most recently wins.
///
/// ```json
/// { "_id": "conf:mangrove", "type": "conf", "device": "mangrove", "schema": 1,
///   "apps": "<apps.conf text>", "apps_updated": 1760000000,
///   "domains": "<site lines>", "domains_updated": 1760000000 }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfLists {
    /// The text of `apps.conf` (names and categories for applications).
    pub apps: String,
    /// When that list last changed, in Unix seconds (0 when it never did).
    pub apps_updated: i64,
    /// The site lines of `domains.conf` (names and categories for websites).
    pub domains: String,
    /// When that list last changed, in Unix seconds.
    pub domains_updated: i64,
}

/// The id of a computer's lists document: `conf:<device>`.
pub fn conf_doc_id(device: &str) -> String {
    format!("conf:{device}")
}

/// The device named by a lists document id; `None` for other ids.
pub fn parse_conf_doc_id(id: &str) -> Option<String> {
    let device = id.strip_prefix("conf:")?;
    (!device.is_empty()).then(|| device.to_string())
}

/// Build the lists document for a computer. `rev` is the revision CouchDB last gave us.
pub fn build_conf_doc(device: &str, lists: &ConfLists, rev: Option<&str>) -> Value {
    let mut doc = json!({
        "_id": conf_doc_id(device),
        "type": "conf",
        "device": device,
        "schema": DOC_SCHEMA,
        "apps": lists.apps,
        "apps_updated": lists.apps_updated,
        "domains": lists.domains,
        "domains_updated": lists.domains_updated,
    });
    if let Some(rev) = rev {
        doc["_rev"] = json!(rev);
    }
    doc
}

/// Read a lists document back into (device, lists). Missing text or times count as empty
/// or 0, so a document from a newer version still works; a wrong id or device is an error.
pub fn parse_conf_doc(doc: &Value) -> Result<(String, ConfLists)> {
    let id = doc["_id"].as_str().context("document has no _id")?;
    let device = parse_conf_doc_id(id).ok_or_else(|| anyhow!("'{id}' is not a lists document"))?;
    if doc["device"].as_str() != Some(device.as_str()) {
        return Err(anyhow!("'{id}' names a different device inside"));
    }
    let text = |key: &str| doc[key].as_str().unwrap_or("").to_string();
    let time = |key: &str| doc[key].as_i64().unwrap_or(0);
    Ok((
        device,
        ConfLists {
            apps: text("apps"),
            apps_updated: time("apps_updated"),
            domains: text("domains"),
            domains_updated: time("domains_updated"),
        },
    ))
}

/// The id of a computer's device-notes document: `devs:<device>` (see [`crate::devices`]).
pub fn devs_doc_id(device: &str) -> String {
    format!("devs:{device}")
}

/// The device named by a device-notes document id; `None` for other ids.
pub fn parse_devs_doc_id(id: &str) -> Option<String> {
    let device = id.strip_prefix("devs:")?;
    (!device.is_empty()).then(|| device.to_string())
}

/// Build the device-notes document for a computer: the notes IT wrote (about itself or any
/// other device). Like every document it has one writer, so there are no conflicts; the
/// computers merge each other's with "newest note wins" (`devices::merge_notes`).
///
/// ```json
/// { "_id": "devs:mangrove", "type": "devs", "device": "mangrove", "schema": 1,
///   "notes": { "pixel-10-pro-xl": { "test": true, "removed": null, "updated": 1760000000 } } }
/// ```
pub fn build_devs_doc(
    device: &str,
    notes: &crate::devices::DeviceNotes,
    rev: Option<&str>,
) -> Value {
    let mut doc = json!({
        "_id": devs_doc_id(device),
        "type": "devs",
        "device": device,
        "schema": DOC_SCHEMA,
        "notes": crate::devices::notes_to_json(notes),
    });
    if let Some(rev) = rev {
        doc["_rev"] = json!(rev);
    }
    doc
}

/// Read a device-notes document back into (writer, notes). Missing notes count as none, so
/// a document from a newer version still works; a wrong id or writer is an error.
pub fn parse_devs_doc(doc: &Value) -> Result<(String, crate::devices::DeviceNotes)> {
    let id = doc["_id"].as_str().context("document has no _id")?;
    let device =
        parse_devs_doc_id(id).ok_or_else(|| anyhow!("'{id}' is not a device-notes document"))?;
    if doc["device"].as_str() != Some(device.as_str()) {
        return Err(anyhow!("'{id}' names a different device inside"));
    }
    Ok((device, crate::devices::notes_from_json(&doc["notes"])))
}

/// Build the document for one computer's day. `rev` is the revision CouchDB last gave us
/// for this document (needed to update it), if there is one.
pub fn build_doc(device: &str, day: i64, rows: &DayRows, rev: Option<&str>) -> Value {
    let mut doc = json!({
        "_id": doc_id(device, day),
        "type": "day",
        "device": device,
        "day": day_string(day),
        "schema": DOC_SCHEMA,
        "intervals": rows.intervals.iter()
            .map(|(s, e, app, ws)| json!([s, e, app, ws])).collect::<Vec<_>>(),
        "listening": rows.listening.iter()
            .map(|(s, e, p)| json!([s, e, p])).collect::<Vec<_>>(),
        "domains": rows.domains.iter()
            .map(|(s, e, d)| json!([s, e, d])).collect::<Vec<_>>(),
    });
    if let Some(rev) = rev {
        doc["_rev"] = json!(rev);
    }
    doc
}

/// Read one of the lists in a document as rows, checking each row's shape.
fn rows_of<T>(doc: &Value, key: &str, convert: impl Fn(&[Value]) -> Option<T>) -> Result<Vec<T>> {
    let Some(list) = doc.get(key) else {
        return Ok(Vec::new());
    };
    let list = list
        .as_array()
        .ok_or_else(|| anyhow!("'{key}' is not a list"))?;
    list.iter()
        .map(|row| {
            row.as_array()
                .and_then(|cells| convert(cells))
                .ok_or_else(|| anyhow!("a row in '{key}' has the wrong shape"))
        })
        .collect()
}

/// Read a day document from CouchDB: (device, day, rows). A document that is not a day
/// document, or is malformed, is an error so the caller can skip it with a message.
pub fn parse_doc(doc: &Value) -> Result<(String, i64, DayRows)> {
    let id = doc["_id"].as_str().context("document has no _id")?;
    let (device, day) = parse_doc_id(id).ok_or_else(|| anyhow!("'{id}' is not a day document"))?;
    // The document's own fields must agree with its id.
    if doc["device"].as_str() != Some(device.as_str()) {
        return Err(anyhow!("'{id}' names a different device inside"));
    }
    let num = |v: &Value| v.as_i64();
    let text = |v: &Value| v.as_str().map(str::to_string);
    let rows = DayRows {
        intervals: rows_of(doc, "intervals", |c| match c {
            [s, e, a, w] => Some((num(s)?, num(e)?, text(a)?, text(w)?)),
            _ => None,
        })?,
        listening: rows_of(doc, "listening", |c| match c {
            [s, e, p] => Some((num(s)?, num(e)?, text(p)?)),
            _ => None,
        })?,
        domains: rows_of(doc, "domains", |c| match c {
            [s, e, d] => Some((num(s)?, num(e)?, text(d)?)),
            _ => None,
        })?,
    };
    Ok((device, day, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_numbers_and_dates_round_trip() {
        assert_eq!(day_string(0), "1970-01-01");
        assert_eq!(day_string(20_767), "2026-11-10");
        assert_eq!(parse_day_string("2026-11-10"), Some(20_767));
        assert_eq!(parse_day_string("2024-02-29"), Some(19_782));
        // Not real dates.
        assert_eq!(parse_day_string("2026-02-30"), None);
        assert_eq!(parse_day_string("2026-13-01"), None);
        assert_eq!(parse_day_string("nonsense"), None);
        assert_eq!(parse_day_string("2026-11-10-01"), None);
        // Every day for a few years survives the round trip.
        for day in -800..25_000 {
            assert_eq!(parse_day_string(&day_string(day)), Some(day), "{day}");
        }
        // Days are UTC days, and negative times floor correctly.
        assert_eq!(day_of(86_399), 0);
        assert_eq!(day_of(86_400), 1);
        assert_eq!(day_of(-1), -1);
    }

    #[test]
    fn document_ids_name_the_device_and_day() {
        assert_eq!(doc_id("mangrove", 20_767), "day:mangrove:2026-11-10");
        assert_eq!(
            parse_doc_id("day:mangrove:2026-11-10"),
            Some(("mangrove".to_string(), 20_767))
        );
        // A device name may itself contain a colon.
        assert_eq!(
            parse_doc_id("day:odd:name:2026-11-10"),
            Some(("odd:name".to_string(), 20_767))
        );
        assert_eq!(parse_doc_id("day::2026-11-10"), None);
        assert_eq!(parse_doc_id("other:mangrove:2026-11-10"), None);
        assert_eq!(parse_doc_id("day:mangrove:soon"), None);
        assert_eq!(parse_doc_id("_design/x"), None);
    }

    fn sample() -> DayRows {
        DayRows {
            intervals: vec![(100, 160, "zen".into(), "1".into())],
            listening: vec![(110, 150, "spotify".into())],
            domains: vec![(120, 140, "github.com".into())],
        }
    }

    #[test]
    fn a_document_round_trips_and_never_holds_titles() {
        let doc = build_doc("mangrove", 20_767, &sample(), Some("3-abc"));
        assert_eq!(doc["_rev"], "3-abc");
        assert_eq!(doc["day"], "2026-11-10");
        // Intervals carry four cells: no title among them.
        assert_eq!(doc["intervals"][0].as_array().unwrap().len(), 4);
        assert!(!doc.to_string().contains("title"));
        let (device, day, rows) = parse_doc(&doc).unwrap();
        assert_eq!((device.as_str(), day), ("mangrove", 20_767));
        assert_eq!(rows, sample());
        // Without a revision there is no _rev field at all.
        assert!(build_doc("mangrove", 20_767, &sample(), None)
            .get("_rev")
            .is_none());
    }

    #[test]
    fn malformed_documents_are_rejected_not_half_applied() {
        let good = build_doc("box", 5, &sample(), None);
        let mut bad = good.clone();
        bad["intervals"] = json!([[1, 2, "zen"]]);
        assert!(parse_doc(&bad).is_err());
        let mut bad = good.clone();
        bad["intervals"] = json!("nope");
        assert!(parse_doc(&bad).is_err());
        let mut bad = good.clone();
        bad["listening"] = json!([[1, "x", "p"]]);
        assert!(parse_doc(&bad).is_err());
        // The device inside must match the id.
        let mut bad = good.clone();
        bad["device"] = json!("other");
        assert!(parse_doc(&bad).is_err());
        assert!(parse_doc(&json!({"_id": "something-else"})).is_err());
        // Missing lists are just empty.
        let mut sparse = good;
        sparse.as_object_mut().unwrap().remove("domains");
        assert!(parse_doc(&sparse).unwrap().2.domains.is_empty());
    }

    #[test]
    fn a_lists_document_survives_a_round_trip_and_checks_its_id() {
        let lists = ConfLists {
            apps: "zen zen Browser\n".into(),
            apps_updated: 5,
            domains: "github.com github Research\n".into(),
            domains_updated: 6,
        };
        let doc = build_conf_doc("mangrove", &lists, Some("2-abc"));
        assert_eq!(doc["_id"], "conf:mangrove");
        assert_eq!(doc["_rev"], "2-abc");
        assert_eq!(
            parse_conf_doc(&doc).unwrap(),
            ("mangrove".to_string(), lists)
        );
        // A document whose device disagrees with its id is refused.
        let mut bad = doc.clone();
        bad["device"] = json!("other");
        assert!(parse_conf_doc(&bad).is_err());
        assert_eq!(parse_conf_doc_id("day:mangrove:2026-01-01"), None);
    }
    #[test]
    fn device_notes_documents_round_trip() {
        use crate::devices::{DeviceNote, DeviceNotes, Removal};
        let mut notes = DeviceNotes::new();
        notes.insert(
            "pixel-10-pro-xl".into(),
            DeviceNote {
                test: true,
                removed: None,
                updated: 100,
            },
        );
        notes.insert(
            "old-phone".into(),
            DeviceNote {
                test: false,
                removed: Some(Removal::Keep),
                updated: 200,
            },
        );
        let doc = build_devs_doc("mangrove", &notes, Some("2-abc"));
        assert_eq!(doc["_id"], "devs:mangrove");
        assert_eq!(doc["_rev"], "2-abc");
        assert_eq!(
            parse_devs_doc(&doc).unwrap(),
            ("mangrove".to_string(), notes)
        );
        // Ids of other kinds are not device-notes documents.
        assert_eq!(parse_devs_doc_id("conf:mangrove"), None);
        assert_eq!(parse_devs_doc_id("devs:"), None);
        // A document whose inside names a different device is refused.
        let mut wrong = doc.clone();
        wrong["device"] = json!("laptop");
        assert!(parse_devs_doc(&wrong).is_err());
        // A document without notes reads as no notes.
        let bare = json!({"_id": "devs:deck", "device": "deck"});
        assert!(parse_devs_doc(&bare).unwrap().1.is_empty());
    }
}
