//! Crew: the boards this device's chats lead (the engine's `crew_board.rs`,
//! docs/crew/crew-board.md), for the Board button on a chat's head
//! (ui/screens/shell/page.luau), which opens the board's live page in the
//! chat's browser panel. The engine's `WatchBoards` stream, published as the
//! shared state `boards`:
//!
//!   { { chat, title, page?, done, total, working, asks, open } }
//!
//! one per board, made again as the engine comes back. An engine that leads
//! no boards (signed out, or not Crew) answers the watch with nothing: the
//! list stays empty and no button shows.

use serde_json::{Value as Json, json};
use std::{cell::RefCell, rc::Rc};
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine::{self, rpc::Watch};

#[derive(Default)]
struct Boards {
    /// Each window's copy of the shared state.
    shared: RefCell<Vec<Shared>>,
    watch: RefCell<Option<Watch>>,
    listening: std::cell::Cell<bool>,
}

thread_local! {
    static BOARDS: Rc<Boards> = Rc::new(Boards::default());
}

pub fn install(host: &ScriptHost) {
    let b = BOARDS.with(Rc::clone);
    b.shared.borrow_mut().push(host.shared("boards", Value::List(Vec::<Value>::new().into())));
    if b.listening.replace(true) {
        return;
    }
    let weak = Rc::downgrade(&b);
    engine::get().on_connect(move |rpc| {
        let Some(b) = weak.upgrade() else { return };
        let publish = Rc::downgrade(&b);
        let watch = rpc.watch("WatchBoards", json!({}), move |item| {
            if let Some(b) = publish.upgrade() {
                b.publish(rows(&item));
            }
        });
        *b.watch.borrow_mut() = Some(watch);
    });
}

impl Boards {
    fn publish(&self, value: Value) {
        for shared in self.shared.borrow().iter() {
            shared.set(value.clone());
        }
    }
}

/// The engine's rows (`BoardRow`) as the scripts read them.
fn rows(item: &Json) -> Value {
    let list: Vec<Value> = item
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let chat = row["chatId"].as_str().filter(|chat| !chat.is_empty())?;
            let counts = &row["counts"];
            let count = |key: &str| counts[key].as_u64().unwrap_or(0);
            let total = ["blocked", "ready", "claimed", "done", "failed", "cancelled"].iter().map(|key| count(key)).sum::<u64>();
            let mut fields = vec![
                ("chat", Value::from(chat)),
                ("title", Value::from(row["title"].as_str().unwrap_or_default())),
                ("done", Value::Num(count("done") as f64)),
                ("total", Value::Num(total as f64)),
                ("working", Value::Num(count("claimed") as f64)),
                ("asks", Value::Num(row["asks"].as_u64().unwrap_or(0) as f64)),
                ("open", Value::Bool(row["open"].as_bool().unwrap_or(false))),
            ];
            if let Some(page) = row["page"].as_str().filter(|page| page.starts_with("http://127.0.0.1:")) {
                fields.push(("page", Value::from(page)));
            }
            Some(Value::record(fields))
        })
        .collect();
    Value::List(list.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_row_reads_as_the_button_needs_it() {
        let item = json!([{
            "chatId": "c1", "title": "Count the lines", "agents": 3, "asks": 1, "open": true,
            "counts": { "done": 2, "claimed": 1, "blocked": 1 },
            "page": "http://127.0.0.1:41234/b/abc/",
        }, { "chatId": "", "title": "no chat" }, {
            "chatId": "c2", "title": "elsewhere", "page": "https://example.com/b/x/",
        }]);
        let Value::List(list) = rows(&item) else { panic!("a list") };
        assert_eq!(list.len(), 2, "a row with no chat is left out");
        assert_eq!(crate::auth::text(&list[0].field("chat").unwrap()), "c1");
        let num = |key: &str| match list[0].field(key) {
            Some(Value::Num(n)) => *n,
            other => panic!("{key}: {other:?}"),
        };
        assert_eq!((num("done"), num("total"), num("working"), num("asks")), (2.0, 4.0, 1.0, 1.0));
        assert_eq!(crate::auth::text(&list[0].field("page").unwrap()), "http://127.0.0.1:41234/b/abc/");
        assert!(list[1].field("page").is_none(), "only a page on this device's loopback opens");
    }
}
