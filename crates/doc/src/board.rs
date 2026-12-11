//! Board messages handed to a chat that runs elsewhere: Board routing for
//! Cloud chats (docs/crew/board-routing.md).
//!
//! A desktop with Agent Board decides which chats each Board message is for.
//! A Cloud chat runs in its sandbox, which has no Board sign-in, so the
//! desktop hands the message over in the chat's doc, in two root maps any
//! device writes:
//! - `board`: the message, by id, as one JSON string (a synced reader never
//!   sees half of one);
//! - `boardShown`: when a turn carried it, by id.
//!
//! The chat's host adds the waiting ones to the chat's next turn and marks
//! them shown. Engines from before this never read either map, so a handed
//! message just waits there.
//!
//! Shown is a key of its own, not a field of the entry: a desktop that hands
//! a message over again before it has the mark (a second desktop, or one
//! that hasn't synced yet) rewrites the entry, never the mark, so the message
//! isn't shown twice. Entries for different messages merge without conflict,
//! and two desktops handing the same message write the same key.

use std::collections::BTreeMap;

use loro::{LoroValue, ValueOrContainer};
use serde::{Deserialize, Serialize};

use crate::schema::{DocError, SessionDoc};

/// The doc's root map of handed Board messages.
const BOARD: &str = "board";
/// The doc's root map of when each was shown.
const BOARD_SHOWN: &str = "boardShown";

/// A handed message no turn carried within this long is dropped unshown.
pub const BOARD_NOTICE_WAIT_MS: i64 = 3 * 24 * 60 * 60 * 1000;
/// A shown message's mark is kept this long, so another desktop's late copy
/// of it isn't shown again.
pub const BOARD_NOTICE_KEPT_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// At most this many wait at once: a desktop hands over no more until a turn
/// has carried some.
pub const BOARD_NOTICES_WAITING: usize = 15;
/// A handed body's length at most, in characters, as a turn reminder shows
/// it: a longer one is cut there and ends with `…`.
pub const BOARD_NOTICE_BODY_CHARS: usize = 1200;

/// One Board message handed to a chat.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BoardNotice {
    /// The Board message id.
    pub id: i64,
    pub thread_id: String,
    pub sender: String,
    /// Who it was sent to (`@all`, `group:…`, `users:…`).
    pub target: String,
    pub kind: String,
    pub priority: String,
    pub subject: String,
    /// At most [`BOARD_NOTICE_BODY_CHARS`].
    pub body: String,
    pub reply_requested: bool,
    /// It mainly asks a person to decide something.
    pub human: bool,
    /// When a desktop handed it over (ms).
    pub handed_at: i64,
    /// When a turn carried it (ms), from `boardShown`. A shown message's
    /// entry goes, so then only `id` and this are left.
    #[serde(skip)]
    pub shown_at: Option<i64>,
}

impl BoardNotice {
    /// Waiting for a turn at `now`: not shown, and not waited out.
    pub fn waiting(&self, now: i64) -> bool {
        self.shown_at.is_none() && now - self.handed_at < BOARD_NOTICE_WAIT_MS
    }
}

/// What handing a message over did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handoff {
    Handed,
    /// The chat has it already (waiting or shown).
    Already,
    /// [`BOARD_NOTICES_WAITING`] wait already.
    Full,
}

impl SessionDoc {
    /// Every handed message this doc holds, by id, shown ones included
    /// (entries that don't read as one are skipped).
    pub fn board_notices(&self) -> BTreeMap<i64, BoardNotice> {
        let shown = self.board_shown();
        let mut notices = BTreeMap::new();
        self.doc().get_map(BOARD).for_each(|key, value| {
            let (Ok(id), ValueOrContainer::Value(LoroValue::String(json))) =
                (key.parse::<i64>(), value)
            else {
                return;
            };
            if let Ok(notice) = serde_json::from_str::<BoardNotice>(&json) {
                let shown_at = shown.get(&id).copied();
                notices.insert(
                    id,
                    BoardNotice {
                        id,
                        shown_at,
                        ..notice
                    },
                );
            }
        });
        for (id, at) in shown {
            notices.entry(id).or_insert(BoardNotice {
                id,
                shown_at: Some(at),
                ..BoardNotice::default()
            });
        }
        notices
    }

    /// When each shown message was shown, by id.
    fn board_shown(&self) -> BTreeMap<i64, i64> {
        let mut shown = BTreeMap::new();
        self.doc().get_map(BOARD_SHOWN).for_each(|key, value| {
            if let (Ok(id), ValueOrContainer::Value(LoroValue::I64(at))) =
                (key.parse::<i64>(), value)
            {
                shown.insert(id, at);
            }
        });
        shown
    }

    /// Those waiting for a turn at `now`, oldest message first.
    pub fn waiting_board_notices(&self, now: i64) -> Vec<BoardNotice> {
        self.board_notices()
            .into_values()
            .filter(|notice| notice.waiting(now))
            .collect()
    }

    /// Hand `notice` to this chat, unless it has it already or is full.
    /// What's past its time goes with it: a chat whose host never shows
    /// them (one from before this) holds no more than one whose host does.
    pub fn hand_board_notice(&self, notice: &BoardNotice) -> Result<Handoff, DocError> {
        let now = notice.handed_at;
        let notices = self.board_notices();
        if notices.contains_key(&notice.id) {
            return Ok(Handoff::Already);
        }
        if notices.values().filter(|held| held.waiting(now)).count() >= BOARD_NOTICES_WAITING {
            return Ok(Handoff::Full);
        }
        self.drop_board_past_its_time(&notices, &[], now)?;
        let mut body: String = notice.body.chars().take(BOARD_NOTICE_BODY_CHARS).collect();
        if notice.body.chars().nth(BOARD_NOTICE_BODY_CHARS).is_some() {
            body.push('…');
        }
        let notice = BoardNotice {
            shown_at: None,
            body,
            ..notice.clone()
        };
        self.doc()
            .get_map(BOARD)
            .insert(&notice.id.to_string(), serde_json::to_string(&notice)?)?;
        self.commit();
        Ok(Handoff::Handed)
    }

    /// Mark `ids` shown at `now` (their entries go: their words aren't needed
    /// again), and drop what's past its time.
    pub fn mark_board_notices_shown(&self, ids: &[i64], now: i64) -> Result<(), DocError> {
        let notices = self.board_notices();
        let board = self.doc().get_map(BOARD);
        let shown = self.doc().get_map(BOARD_SHOWN);
        let mut changed = false;
        for id in ids {
            if notices
                .get(id)
                .is_some_and(|notice| notice.shown_at.is_none())
            {
                let key = id.to_string();
                shown.insert(&key, now)?;
                board.delete(&key)?;
                changed = true;
            }
        }
        changed |= self.drop_board_past_its_time(&notices, ids, now)?;
        if changed {
            self.commit();
        }
        Ok(())
    }

    /// Among `notices` (as read before this change), all but `skip`, delete
    /// at `now`: a shown message's entry (a late copy wrote it back) and,
    /// after [`BOARD_NOTICE_KEPT_MS`], its mark; a waiting one's entry once
    /// it's waited out ([`BOARD_NOTICE_WAIT_MS`]). Whether any went.
    fn drop_board_past_its_time(
        &self,
        notices: &BTreeMap<i64, BoardNotice>,
        skip: &[i64],
        now: i64,
    ) -> Result<bool, DocError> {
        let board = self.doc().get_map(BOARD);
        let shown = self.doc().get_map(BOARD_SHOWN);
        let mut dropped = false;
        for (id, notice) in notices.iter().filter(|(id, _)| !skip.contains(id)) {
            let key = id.to_string();
            match notice.shown_at {
                Some(at) => {
                    if board.get(&key).is_some() {
                        board.delete(&key)?;
                        dropped = true;
                    }
                    if now - at >= BOARD_NOTICE_KEPT_MS {
                        shown.delete(&key)?;
                        dropped = true;
                    }
                }
                None if now - notice.handed_at >= BOARD_NOTICE_WAIT_MS => {
                    board.delete(&key)?;
                    dropped = true;
                }
                None => {}
            }
        }
        Ok(dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 60 * 60 * 1000;

    fn notice(id: i64, handed_at: i64) -> BoardNotice {
        BoardNotice {
            id,
            thread_id: format!("t{id}"),
            sender: "ops".into(),
            target: "@all".into(),
            kind: "fyi".into(),
            priority: "normal".into(),
            subject: format!("subject {id}"),
            body: "body".into(),
            handed_at,
            ..BoardNotice::default()
        }
    }

    fn ids(notices: &[BoardNotice]) -> Vec<i64> {
        notices.iter().map(|notice| notice.id).collect()
    }

    fn exchange(a: &SessionDoc, b: &SessionDoc) {
        b.import(&a.export(loro::ExportMode::all_updates()).unwrap())
            .unwrap();
        a.import(&b.export(loro::ExportMode::all_updates()).unwrap())
            .unwrap();
    }

    #[test]
    fn a_handed_message_waits_until_a_turn_shows_it_and_is_handed_once() {
        let doc = SessionDoc::init("chat").unwrap();
        assert_eq!(
            doc.hand_board_notice(&notice(7, HOUR)).unwrap(),
            Handoff::Handed
        );
        assert_eq!(
            doc.hand_board_notice(&notice(7, 2 * HOUR)).unwrap(),
            Handoff::Already
        );
        assert_eq!(
            doc.hand_board_notice(&notice(5, 2 * HOUR)).unwrap(),
            Handoff::Handed
        );
        let waiting = doc.waiting_board_notices(3 * HOUR);
        assert_eq!(ids(&waiting), [5, 7], "oldest message first");
        assert_eq!(waiting[1], notice(7, HOUR), "as handed, the first time");

        doc.mark_board_notices_shown(&[5], 4 * HOUR).unwrap();
        assert_eq!(ids(&doc.waiting_board_notices(4 * HOUR)), [7]);
        let shown = &doc.board_notices()[&5];
        assert_eq!(shown.shown_at, Some(4 * HOUR));
        assert!(
            shown.subject.is_empty() && shown.body.is_empty(),
            "a shown message keeps only when"
        );
        assert_eq!(
            doc.hand_board_notice(&notice(5, 5 * HOUR)).unwrap(),
            Handoff::Already,
            "never shown twice"
        );
    }

    #[test]
    fn old_entries_go_and_a_full_chat_takes_no_more() {
        let doc = SessionDoc::init("chat").unwrap();
        for id in 1..=BOARD_NOTICES_WAITING as i64 {
            assert_eq!(
                doc.hand_board_notice(&notice(id, HOUR)).unwrap(),
                Handoff::Handed
            );
        }
        assert_eq!(
            doc.hand_board_notice(&notice(99, HOUR)).unwrap(),
            Handoff::Full
        );
        doc.mark_board_notices_shown(&[1], 2 * HOUR).unwrap();
        assert_eq!(
            doc.hand_board_notice(&notice(99, 2 * HOUR)).unwrap(),
            Handoff::Handed
        );

        // Waited out: not offered, then dropped at the next mark.
        let late = HOUR + BOARD_NOTICE_WAIT_MS;
        assert_eq!(ids(&doc.waiting_board_notices(late)), [99]);
        doc.mark_board_notices_shown(&[], late).unwrap();
        assert_eq!(
            doc.board_notices().keys().copied().collect::<Vec<_>>(),
            [1, 99]
        );
        // A shown mark goes once it's been kept long enough.
        doc.mark_board_notices_shown(&[], 2 * HOUR + BOARD_NOTICE_KEPT_MS)
            .unwrap();
        assert!(doc.board_notices().is_empty());
    }

    #[test]
    fn a_chat_whose_turns_never_show_them_keeps_no_more_than_waits() {
        let doc = SessionDoc::init("chat").unwrap();
        doc.hand_board_notice(&notice(1, HOUR)).unwrap();
        doc.hand_board_notice(&notice(2, 2 * HOUR)).unwrap();
        // No turn marks anything (its host is from before handed messages):
        // the next one handed takes the waited-out entries with it.
        let later = HOUR + BOARD_NOTICE_WAIT_MS;
        assert_eq!(
            doc.hand_board_notice(&notice(3, later)).unwrap(),
            Handoff::Handed
        );
        assert_eq!(
            doc.board_notices().keys().copied().collect::<Vec<_>>(),
            [2, 3]
        );
    }

    #[test]
    fn handed_messages_reach_the_host_and_its_marks_come_back() {
        let desktop = SessionDoc::init("chat").unwrap();
        let host = SessionDoc::from_doc(loro::LoroDoc::new());
        host.import(&desktop.export_snapshot().unwrap()).unwrap();
        let long = BoardNotice {
            body: "x".repeat(BOARD_NOTICE_BODY_CHARS + 10),
            ..notice(3, HOUR)
        };
        desktop.hand_board_notice(&long).unwrap();
        host.import(&desktop.export(loro::ExportMode::all_updates()).unwrap())
            .unwrap();
        let waiting = host.waiting_board_notices(HOUR);
        assert_eq!(waiting.len(), 1);
        let body = &waiting[0].body;
        assert_eq!(
            body.chars().count(),
            BOARD_NOTICE_BODY_CHARS + 1,
            "the body as a reminder shows it"
        );
        assert!(body.ends_with("x…"), "cut where a reminder cuts it");

        // The host marks it shown while the desktop hands another.
        host.mark_board_notices_shown(&[3], 2 * HOUR).unwrap();
        desktop.hand_board_notice(&notice(4, 2 * HOUR)).unwrap();
        exchange(&desktop, &host);
        for doc in [&desktop, &host] {
            assert_eq!(ids(&doc.waiting_board_notices(2 * HOUR)), [4]);
            assert_eq!(doc.board_notices()[&3].shown_at, Some(2 * HOUR));
        }
    }

    #[test]
    fn a_late_copy_from_a_desktop_without_the_mark_isnt_shown_again() {
        let desktop = SessionDoc::init("chat").unwrap();
        let other = SessionDoc::from_doc(loro::LoroDoc::new());
        let host = SessionDoc::from_doc(loro::LoroDoc::new());
        other.import(&desktop.export_snapshot().unwrap()).unwrap();
        // The other desktop has written more, so its next write outranks
        // the host's mark: the same key would let it win.
        for id in 100..120 {
            other.hand_board_notice(&notice(id, HOUR)).unwrap();
            other.mark_board_notices_shown(&[id], HOUR).unwrap();
        }
        desktop.hand_board_notice(&notice(5, HOUR)).unwrap();
        host.import(&desktop.export(loro::ExportMode::all_updates()).unwrap())
            .unwrap();
        host.mark_board_notices_shown(&[5], 2 * HOUR).unwrap();
        // The other desktop hands it over before it has either.
        assert_eq!(
            other.hand_board_notice(&notice(5, 3 * HOUR)).unwrap(),
            Handoff::Handed
        );
        exchange(&other, &host);
        exchange(&desktop, &host);
        for doc in [&desktop, &other, &host] {
            assert!(doc.waiting_board_notices(3 * HOUR).is_empty(), "shown once");
            assert_eq!(doc.board_notices()[&5].shown_at, Some(2 * HOUR));
        }
        // The copy it wrote back goes at the next mark.
        host.mark_board_notices_shown(&[], 3 * HOUR).unwrap();
        assert!(host.doc().get_map(BOARD).get("5").is_none());
    }

    #[test]
    fn an_entry_that_doesnt_read_is_skipped() {
        let doc = SessionDoc::init("chat").unwrap();
        let map = doc.doc().get_map(BOARD);
        map.insert("not-an-id", "{}").unwrap();
        map.insert("8", "not json").unwrap();
        map.insert("9", 9).unwrap();
        doc.doc()
            .get_map(BOARD_SHOWN)
            .insert("11", "yesterday")
            .unwrap();
        doc.commit();
        doc.hand_board_notice(&notice(10, HOUR)).unwrap();
        assert_eq!(
            doc.board_notices().keys().copied().collect::<Vec<_>>(),
            [10]
        );
    }
}
