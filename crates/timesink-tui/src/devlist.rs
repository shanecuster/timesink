//! The device list (the `d` key): which computers and phones to look at, which are only
//! for testing, and which to remove.
//!
//! Like `assign.rs`, this file holds only the state machine and the key handling, so it can
//! be tested without a terminal or any files. The caller does what an [`Action`] asks.

use crossterm::event::{KeyCode, KeyEvent};
use timesink_core::devices::{DeviceRow, DeviceStatus, Removal};

/// Where the device list is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DevList {
    /// Not open.
    #[default]
    Closed,
    /// Showing the list.
    Open {
        /// Highlighted row (an index into [`listed`]).
        sel: usize,
        /// A question being asked about removing the highlighted device, if any.
        ask: Ask,
    },
}

/// A question shown at the bottom of the list while removing a device.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Ask {
    /// No question.
    #[default]
    None,
    /// Keep or delete the data of this device?
    KeepOrDelete(String),
    /// Really delete it? (the second, final question)
    ConfirmDelete(String),
}

/// What the caller must do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Nothing (the key only moved the highlight or opened a question).
    None,
    /// Show a short message in the footer.
    Message(String),
    /// Switch this device on or off in the views on this screen.
    ToggleShown(String),
    /// Mark or unmark a device as a test device, for every computer.
    SetTest(String, bool),
    /// Look at this device alone.
    ViewOnly(String),
    /// Go back to all the shown devices.
    ViewAll,
    /// Remove a device, keeping or deleting its data.
    Remove(String, Removal),
    /// Bring a removed device back into the list.
    Restore(String),
}

/// The rows the list shows, in order: devices in the list (by name), then removed ones. A
/// device deleted for good has no row at all.
pub fn listed(rows: &[DeviceRow]) -> Vec<&DeviceRow> {
    let mut out: Vec<&DeviceRow> = rows
        .iter()
        .filter(|r| r.status != DeviceStatus::Gone)
        .collect();
    // `false` sorts before `true`, so removed devices go last; the sort is stable, so names
    // (already sorted by `device_rows`) stay in order inside each group.
    out.sort_by_key(|r| r.status == DeviceStatus::Retired);
    out
}

/// Open the list with the cursor on `device` (or the first row).
pub fn open(rows: &[DeviceRow], device: Option<&str>) -> DevList {
    let sel = device
        .and_then(|d| listed(rows).iter().position(|r| r.name == d))
        .unwrap_or(0);
    DevList::Open {
        sel,
        ask: Ask::None,
    }
}

/// Handle one key while the list is open. `rows` are the current device rows.
pub fn handle_key(state: &mut DevList, rows: &[DeviceRow], key: KeyEvent) -> Action {
    let DevList::Open { sel, ask } = state else {
        return Action::None;
    };
    let shown = listed(rows);
    // The list may have shrunk since the cursor was placed (a device was deleted).
    *sel = (*sel).min(shown.len().saturating_sub(1));

    // A question has the keyboard until it is answered.
    match ask.clone() {
        Ask::KeepOrDelete(device) => {
            *ask = Ask::None;
            return match key.code {
                KeyCode::Char('k') => Action::Remove(device, Removal::Keep),
                // Not yet: delete is irreversible, so it asks a second time.
                KeyCode::Char('d') => {
                    *ask = Ask::ConfirmDelete(device);
                    Action::None
                }
                _ => Action::None, // Esc or anything else cancels
            };
        }
        Ask::ConfirmDelete(device) => {
            *ask = Ask::None;
            return match key.code {
                KeyCode::Char('y') => Action::Remove(device, Removal::Delete),
                _ => Action::None,
            };
        }
        Ask::None => {}
    }

    let Some(row) = shown.get(*sel).copied() else {
        // An empty list: only closing makes sense.
        if matches!(key.code, KeyCode::Esc | KeyCode::Char('d' | 'q' | '?')) {
            *state = DevList::Closed;
        }
        return Action::None;
    };
    let retired = row.status == DeviceStatus::Retired;
    match key.code {
        KeyCode::Esc | KeyCode::Char('d' | 'q' | '?') => {
            *state = DevList::Closed;
            Action::None
        }
        KeyCode::Down | KeyCode::Char('j') => {
            *sel = (*sel + 1).min(shown.len() - 1);
            Action::None
        }
        KeyCode::Up | KeyCode::Char('k') => {
            *sel = sel.saturating_sub(1);
            Action::None
        }
        // Show or hide on this screen (a removed device is not in the views to begin with).
        KeyCode::Char(' ') | KeyCode::Enter if !retired => Action::ToggleShown(row.name.clone()),
        KeyCode::Char('t') if !retired => Action::SetTest(row.name.clone(), !row.test),
        KeyCode::Char('o') => Action::ViewOnly(row.name.clone()),
        KeyCode::Char('a') => Action::ViewAll,
        KeyCode::Char('x') if retired => Action::Restore(row.name.clone()),
        KeyCode::Char('x') if row.this_computer => Action::Message(
            " this computer cannot be removed here; remove it from another device".into(),
        ),
        KeyCode::Char('x') => {
            *ask = Ask::KeepOrDelete(row.name.clone());
            Action::None
        }
        _ => Action::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    /// A key press with no modifiers.
    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    /// One row of the list.
    fn row(name: &str, status: DeviceStatus, test: bool, this: bool) -> DeviceRow {
        DeviceRow {
            name: name.into(),
            status,
            test,
            this_computer: this,
        }
    }

    /// mangrove (this one), a test phone, an old removed phone and a deleted one.
    fn rows() -> Vec<DeviceRow> {
        vec![
            row("gone", DeviceStatus::Gone, false, false),
            row("mangrove", DeviceStatus::Shown, false, true),
            row("old-phone", DeviceStatus::Retired, false, false),
            row("pixel", DeviceStatus::Hidden, true, false),
        ]
    }

    #[test]
    fn removed_devices_come_last_and_deleted_ones_are_not_listed() {
        let all = rows();
        let names: Vec<&str> = listed(&all).iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["mangrove", "pixel", "old-phone"]);
    }

    #[test]
    fn the_cursor_starts_on_the_device_being_viewed() {
        assert_eq!(
            open(&rows(), Some("pixel")),
            DevList::Open {
                sel: 1,
                ask: Ask::None
            }
        );
        // An unknown device, or none, starts at the top.
        assert!(matches!(
            open(&rows(), Some("x")),
            DevList::Open { sel: 0, .. }
        ));
        assert!(matches!(open(&rows(), None), DevList::Open { sel: 0, .. }));
    }

    #[test]
    fn keys_move_toggle_flag_and_view() {
        let r = rows();
        let mut s = open(&r, None);
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char(' '))),
            Action::ToggleShown("mangrove".into())
        );
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('j'))),
            Action::None
        );
        // On the test phone: `t` clears the flag (it is set), `o` looks at it alone.
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('t'))),
            Action::SetTest("pixel".into(), false)
        );
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('o'))),
            Action::ViewOnly("pixel".into())
        );
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('a'))),
            Action::ViewAll
        );
        // The cursor stops at the last row.
        handle_key(&mut s, &r, key(KeyCode::Down));
        handle_key(&mut s, &r, key(KeyCode::Down));
        assert!(matches!(s, DevList::Open { sel: 2, .. }));
        // On the removed phone: show/hide and the test flag do nothing, `x` restores it,
        // and it can still be looked at.
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char(' '))),
            Action::None
        );
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('t'))),
            Action::None
        );
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('x'))),
            Action::Restore("old-phone".into())
        );
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('o'))),
            Action::ViewOnly("old-phone".into())
        );
        // Esc closes.
        handle_key(&mut s, &r, key(KeyCode::Esc));
        assert_eq!(s, DevList::Closed);
    }

    #[test]
    fn this_computer_cannot_be_removed() {
        let r = rows();
        let mut s = open(&r, None);
        assert!(matches!(
            handle_key(&mut s, &r, key(KeyCode::Char('x'))),
            Action::Message(_)
        ));
        // No question was opened.
        assert!(matches!(s, DevList::Open { ask: Ask::None, .. }));
    }

    #[test]
    fn keeping_takes_one_answer_and_deleting_asks_twice() {
        let r = rows();
        let mut s = open(&r, Some("pixel"));
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('x'))),
            Action::None
        );
        assert!(matches!(
            s,
            DevList::Open {
                ask: Ask::KeepOrDelete(_),
                ..
            }
        ));
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('k'))),
            Action::Remove("pixel".into(), Removal::Keep)
        );

        // Delete: the first answer only opens the second question.
        handle_key(&mut s, &r, key(KeyCode::Char('x')));
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('d'))),
            Action::None
        );
        assert!(matches!(
            s,
            DevList::Open {
                ask: Ask::ConfirmDelete(_),
                ..
            }
        ));
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('y'))),
            Action::Remove("pixel".into(), Removal::Delete)
        );
        assert!(matches!(s, DevList::Open { ask: Ask::None, .. }));
    }

    #[test]
    fn any_other_key_cancels_a_question_and_nothing_is_removed() {
        let r = rows();
        let mut s = open(&r, Some("pixel"));
        handle_key(&mut s, &r, key(KeyCode::Char('x')));
        assert_eq!(handle_key(&mut s, &r, key(KeyCode::Esc)), Action::None);
        assert!(matches!(s, DevList::Open { ask: Ask::None, .. }));
        // The second question is cancelled by anything but `y`, including Enter.
        handle_key(&mut s, &r, key(KeyCode::Char('x')));
        handle_key(&mut s, &r, key(KeyCode::Char('d')));
        assert_eq!(handle_key(&mut s, &r, key(KeyCode::Enter)), Action::None);
        assert!(matches!(s, DevList::Open { ask: Ask::None, .. }));
    }

    #[test]
    fn a_list_that_shrank_does_not_leave_the_cursor_past_the_end() {
        let mut r = rows();
        let mut s = open(&r, Some("old-phone")); // the last row
        r.retain(|x| x.name != "old-phone");
        assert_eq!(
            handle_key(&mut s, &r, key(KeyCode::Char('o'))),
            Action::ViewOnly("pixel".into())
        );
    }
}
