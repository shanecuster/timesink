//! What the computers say about each other: "this one is only for testing" and "this one
//! is gone".
//!
//! Every computer and phone that syncs can write a short note about any device (itself or
//! another one). The notes are shared through CouchDB like the lists of names and
//! categories: each computer writes only its own document (`devs:<device>`, see
//! `syncdoc`), and everyone merges all of them. For one device, the note written most
//! recently wins.
//!
//! What you actually see is decided here too ([`device_rows`]): a device is shown unless it
//! is marked as a test device (shown only if you turned it on yourself), and a device that
//! was removed leaves the list. Your own show/hide choices never leave the computer you
//! made them on; they are passed in as `choices`.

use std::collections::BTreeMap;

use serde_json::{json, Value};

/// What happens to a removed device's recorded time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// The device leaves the list, but its history still counts in the "all devices"
    /// totals (the usual choice for an old phone replaced by a new one).
    Keep,
    /// The device and everything recorded on it are deleted, here and on the server.
    Delete,
}

impl Removal {
    /// The word saved in documents.
    fn word(self) -> &'static str {
        match self {
            Removal::Keep => "keep",
            Removal::Delete => "delete",
        }
    }

    /// Read the saved word back; anything unknown (say, from a newer version) means "not
    /// removed", so an old version never hides or deletes more than it understands.
    fn from_word(word: &str) -> Option<Removal> {
        match word {
            "keep" => Some(Removal::Keep),
            "delete" => Some(Removal::Delete),
            _ => None,
        }
    }
}

/// One note about one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeviceNote {
    /// Marked as a test device (an emulator, a phone used only for trying things out). Test
    /// devices are hidden from the totals unless you switch them on yourself.
    pub test: bool,
    /// Removed from the list, and whether its data stays or goes.
    pub removed: Option<Removal>,
    /// When the note was written, in Unix seconds. The newest note for a device wins.
    pub updated: i64,
}

/// Notes by device name. A device with no entry has no note: not a test device, not removed.
pub type DeviceNotes = BTreeMap<String, DeviceNote>;

/// Combine every computer's notes into one. `layers` is (writer's name, its notes). For each
/// device the newest note wins; two notes written in the same second are settled by the
/// writer's name, so every computer picks the same one.
pub fn merge_notes(layers: &[(&str, &DeviceNotes)]) -> DeviceNotes {
    // For each device keep the winning note together with who wrote it.
    let mut best: BTreeMap<&str, (&str, DeviceNote)> = BTreeMap::new();
    for (writer, notes) in layers {
        for (device, note) in notes.iter() {
            let beats = match best.get(device.as_str()) {
                None => true,
                // Compare (time, writer) pairs: a later time wins, then the later name.
                Some((other_writer, other)) => {
                    (note.updated, *writer) > (other.updated, *other_writer)
                }
            };
            if beats {
                best.insert(device.as_str(), (writer, *note));
            }
        }
    }
    best.into_iter()
        .map(|(device, (_, note))| (device.to_string(), note))
        .collect()
}

/// A note that sets or clears the test flag, starting from the device's current note. The
/// time is `now`, but never earlier than one second after the note it replaces, so a change
/// always beats what it changes even when two clocks disagree a little.
pub fn with_test(current: Option<&DeviceNote>, test: bool, now: i64) -> DeviceNote {
    let current = current.copied().unwrap_or_default();
    DeviceNote {
        test,
        removed: current.removed,
        updated: now.max(current.updated + 1),
    }
}

/// A note that removes a device (`Some`) or brings it back (`None`), keeping its test flag.
pub fn with_removal(
    current: Option<&DeviceNote>,
    removed: Option<Removal>,
    now: i64,
) -> DeviceNote {
    let current = current.copied().unwrap_or_default();
    DeviceNote {
        test: current.test,
        removed,
        updated: now.max(current.updated + 1),
    }
}

/// Where a device stands for the person looking at the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatus {
    /// In the list and counted in the totals.
    Shown,
    /// In the list but switched off: not counted (a test device, or one you turned off).
    Hidden,
    /// Removed with "keep its data": not in the list, but still counted in the totals.
    Retired,
    /// Removed with "delete its data": not in the list and never counted.
    Gone,
}

/// One line of the device list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    /// The device's name.
    pub name: String,
    /// Where it stands.
    pub status: DeviceStatus,
    /// Whether it is marked as a test device.
    pub test: bool,
    /// True for the computer or phone you are using.
    pub this_computer: bool,
}

/// Work out the status of every device.
///
/// - `names`: every device that has recorded time here (`Db::devices`). `this` is added
///   when missing, so your own device is always listed, even before it has recorded anything.
/// - `notes`: the merged notes.
/// - `choices`: your own show (`true`) or hide (`false`) choices on this screen. A choice
///   beats the default; with no choice a device is shown unless it is a test device.
///
/// Rows come back sorted by name.
pub fn device_rows(
    names: &[String],
    this: &str,
    notes: &DeviceNotes,
    choices: &BTreeMap<String, bool>,
) -> Vec<DeviceRow> {
    let mut all: Vec<&str> = names.iter().map(String::as_str).collect();
    all.push(this);
    all.sort_unstable();
    all.dedup();
    all.into_iter()
        .map(|name| {
            let note = notes.get(name).copied().unwrap_or_default();
            let status = match note.removed {
                Some(Removal::Delete) => DeviceStatus::Gone,
                Some(Removal::Keep) => DeviceStatus::Retired,
                None => {
                    // Your own choice first; otherwise shown unless it is a test device.
                    let shown = choices.get(name).copied().unwrap_or(!note.test);
                    if shown {
                        DeviceStatus::Shown
                    } else {
                        DeviceStatus::Hidden
                    }
                }
            };
            DeviceRow {
                name: name.to_string(),
                status,
                test: note.test,
                this_computer: name == this,
            }
        })
        .collect()
}

/// The devices the "all devices" totals must leave out: hidden ones and deleted ones.
/// (Retired devices stay in on purpose, so history survives a change of phone.)
pub fn excluded_devices(rows: &[DeviceRow]) -> Vec<String> {
    rows.iter()
        .filter(|r| matches!(r.status, DeviceStatus::Hidden | DeviceStatus::Gone))
        .map(|r| r.name.clone())
        .collect()
}

/// The notes as JSON, for the shared document and for the copy kept in the database:
/// `{ "<device>": { "test": false, "removed": null | "keep" | "delete", "updated": 123 } }`.
pub fn notes_to_json(notes: &DeviceNotes) -> Value {
    let mut map = serde_json::Map::new();
    for (device, note) in notes {
        map.insert(
            device.clone(),
            json!({
                "test": note.test,
                "removed": note.removed.map(Removal::word),
                "updated": note.updated,
            }),
        );
    }
    Value::Object(map)
}

/// Read notes back from JSON. Anything missing counts as "no note" (not a test device, not
/// removed, time 0), so a document from a newer version still reads; something that is not
/// an object gives no notes at all.
pub fn notes_from_json(value: &Value) -> DeviceNotes {
    let mut notes = DeviceNotes::new();
    if let Some(map) = value.as_object() {
        for (device, entry) in map {
            notes.insert(
                device.clone(),
                DeviceNote {
                    test: entry["test"].as_bool().unwrap_or(false),
                    removed: entry["removed"].as_str().and_then(Removal::from_word),
                    updated: entry["updated"].as_i64().unwrap_or(0),
                },
            );
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A note with the given facts.
    fn note(test: bool, removed: Option<Removal>, updated: i64) -> DeviceNote {
        DeviceNote {
            test,
            removed,
            updated,
        }
    }

    /// Notes holding a single entry.
    fn one(device: &str, n: DeviceNote) -> DeviceNotes {
        DeviceNotes::from([(device.to_string(), n)])
    }

    #[test]
    fn the_newest_note_for_a_device_wins() {
        let old = one("pixel", note(true, None, 100));
        let new = one("pixel", note(false, None, 200));
        // The order the layers are given in does not matter.
        let a = merge_notes(&[("mangrove", &old), ("laptop", &new)]);
        let b = merge_notes(&[("laptop", &new), ("mangrove", &old)]);
        assert_eq!(a, b);
        assert!(!a["pixel"].test);
    }

    #[test]
    fn a_tie_is_settled_the_same_way_everywhere() {
        let x = one("pixel", note(true, None, 100));
        let y = one("pixel", note(false, None, 100));
        let a = merge_notes(&[("aaa", &x), ("zzz", &y)]);
        let b = merge_notes(&[("zzz", &y), ("aaa", &x)]);
        assert_eq!(a, b);
        // The later writer name wins a tie.
        assert!(!a["pixel"].test);
    }

    #[test]
    fn different_devices_keep_their_own_notes() {
        let a = one("pixel", note(true, None, 100));
        let b = one("deck", note(false, Some(Removal::Keep), 50));
        let merged = merge_notes(&[("one", &a), ("two", &b)]);
        assert!(merged["pixel"].test);
        assert_eq!(merged["deck"].removed, Some(Removal::Keep));
    }

    #[test]
    fn a_change_always_beats_the_note_it_changes() {
        let current = note(true, None, 1_000);
        // A clock running behind still wins: the new note is one second later at least.
        let flipped = with_test(Some(&current), false, 500);
        assert_eq!(flipped.updated, 1_001);
        assert!(!flipped.test);
        // Removing keeps the test flag, bringing back keeps it too.
        let removed = with_removal(Some(&flipped), Some(Removal::Keep), 2_000);
        assert!(
            !removed.test && removed.removed == Some(Removal::Keep) && removed.updated == 2_000
        );
        let back = with_removal(Some(&removed), None, 2_000);
        assert_eq!(back.removed, None);
        assert_eq!(back.updated, 2_001);
        // With no note yet, the time is simply now.
        assert_eq!(with_test(None, true, 77).updated, 77);
    }

    #[test]
    fn a_new_device_is_shown_and_a_test_device_is_hidden_until_you_choose() {
        let names = vec![
            "mangrove".to_string(),
            "pixel".to_string(),
            "retroid".to_string(),
        ];
        let notes = one("pixel", note(true, None, 10));
        let rows = device_rows(&names, "mangrove", &notes, &BTreeMap::new());
        let status = |n: &str| rows.iter().find(|r| r.name == n).unwrap().status;
        assert_eq!(status("mangrove"), DeviceStatus::Shown);
        assert_eq!(status("retroid"), DeviceStatus::Shown); // new devices just appear
        assert_eq!(status("pixel"), DeviceStatus::Hidden); // test device: off by default
        assert!(
            rows.iter()
                .find(|r| r.name == "mangrove")
                .unwrap()
                .this_computer
        );
        assert_eq!(excluded_devices(&rows), vec!["pixel".to_string()]);

        // Your own choice beats the default, in both directions.
        let choices = BTreeMap::from([("pixel".to_string(), true), ("retroid".to_string(), false)]);
        let rows = device_rows(&names, "mangrove", &notes, &choices);
        let status = |n: &str| rows.iter().find(|r| r.name == n).unwrap().status;
        assert_eq!(status("pixel"), DeviceStatus::Shown);
        assert_eq!(status("retroid"), DeviceStatus::Hidden);
    }

    #[test]
    fn removed_devices_leave_the_list_but_only_deleted_ones_leave_the_totals() {
        let names = vec![
            "old-phone".to_string(),
            "mangrove".to_string(),
            "dead".to_string(),
        ];
        let mut notes = one("old-phone", note(false, Some(Removal::Keep), 10));
        notes.insert("dead".into(), note(false, Some(Removal::Delete), 10));
        // Even a choice to show cannot bring back a removed device.
        let choices = BTreeMap::from([("old-phone".to_string(), true), ("dead".to_string(), true)]);
        let rows = device_rows(&names, "mangrove", &notes, &choices);
        let status = |n: &str| rows.iter().find(|r| r.name == n).unwrap().status;
        assert_eq!(status("old-phone"), DeviceStatus::Retired);
        assert_eq!(status("dead"), DeviceStatus::Gone);
        assert_eq!(excluded_devices(&rows), vec!["dead".to_string()]);
    }

    #[test]
    fn this_computer_is_listed_even_before_it_has_recorded_anything() {
        let rows = device_rows(&[], "mangrove", &DeviceNotes::new(), &BTreeMap::new());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "mangrove");
        assert!(rows[0].this_computer);
    }

    #[test]
    fn notes_survive_json_and_tolerate_odd_documents() {
        let mut notes = one("pixel", note(true, None, 5));
        notes.insert("old".into(), note(false, Some(Removal::Delete), 9));
        assert_eq!(notes_from_json(&notes_to_json(&notes)), notes);
        // Unknown words and missing fields read as "no note" instead of failing.
        let odd = json!({ "x": { "removed": "vanish" }, "y": 3 });
        let read = notes_from_json(&odd);
        assert_eq!(read["x"], DeviceNote::default());
        assert_eq!(read["y"], DeviceNote::default());
        assert!(notes_from_json(&json!("not an object")).is_empty());
    }
}
