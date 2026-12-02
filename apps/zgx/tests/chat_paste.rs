//! A paste into the composer, as Zeron's takes one (crates/ui composer.rs
//! `paste`): text goes in; a picture on the clipboard (a screenshot) becomes
//! an image the message carries, the host writing it out (src/pasted.rs,
//! stubbed by the chat fixture as `store.paste_image`). The page is the
//! chat fixture (`ui/chat_fixture.luau`), mounted headless; a paste arrives
//! as the platform hands it to the field (`Ui::paste_into`, with no text
//! for an image), which the Lua test kit can't send.

use std::path::PathBuf;

use zgx::input::{InputEvent, Key, Modifiers};
use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

/// The chat fixture on session `s2`, 960 by 700, the message box focused.
fn session() -> TestApp {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(2);
    assert!(app.host.run_command("go_s2"), "the fixture opens s2");
    app.frames(30);
    app.click(r#"role:textbox "Message""#);
    app.frames(5);
    app
}

/// A paste into the focused field: `text`, or none (a picture).
fn paste(app: &mut TestApp, text: Option<&str>) {
    let editor = app.ui.focused_editor().expect("the message box has the keyboard");
    app.ui.paste_into(&editor, text);
    app.frames(10);
}

fn send_key(app: &mut TestApp, key: Key, modifiers: Modifiers) {
    app.ui.dispatch(InputEvent::KeyDown {
        key,
        modifiers,
        repeat: false,
    });
    app.settle();
    app.frames(6);
}

fn undo_mods() -> Modifiers {
    Modifiers {
        meta: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Modifiers::default()
    }
}

fn cargo_len(app: &TestApp) -> usize {
    app.host
        .states()
        .into_iter()
        .find_map(|(key, value)| match value {
            Value::List(items) if key == "chat.composer.cargo" => Some(items.len()),
            _ => None,
        })
        .unwrap_or(0)
}

fn draft(app: &mut TestApp) -> String {
    let tree = app.tree();
    tree.lines()
        .find_map(|l| l.split_once(r#"textbox "Message" =""#).map(|(_, rest)| rest.to_owned()))
        .and_then(|rest| rest.rsplit_once('"').map(|(text, _)| text.to_owned()))
        .unwrap_or_default()
}

fn calls(app: &TestApp) -> String {
    app.host
        .states()
        .into_iter()
        .find_map(|(key, value)| match value {
            Value::Str(s) if key == "calls" => Some(s.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

#[test]
fn a_pasted_picture_is_carried_as_an_image() {
    let mut app = session();
    paste(&mut app, None);
    assert!(calls(&app).contains("paste_image"), "the host was asked for the picture: {}", calls(&app));
    assert_eq!(draft(&mut app), "Image 1 ", "pasted image inserts inline Image 1 chip");
    assert_eq!(cargo_len(&app), 1, "pasted image is staged in cargo");
    assert!(
        app.find(r#"#chat-composer >> role:button ~"Image""#).is_none(),
        "inline image should not show a duplicate cargo strip tile"
    );
    let compact_h = app.bounds("#chat-composer").height;
    assert!(compact_h < 120.0, "inline image pill should stay compact, got {compact_h}");

    // A second paste inserts Image 2 beside Image 1.
    paste(&mut app, None);
    assert_eq!(draft(&mut app), "Image 1 Image 2 ", "second pasted image adds Image 2 inline");
    assert_eq!(cargo_len(&app), 2, "both pasted images are staged in cargo");

    // Backspace deletes Image 2 and unstages it; Cmd+Z restores both chip and cargo.
    send_key(&mut app, Key::Backspace, Modifiers::default());
    send_key(&mut app, Key::Backspace, Modifiers::default());
    assert_eq!(draft(&mut app), "Image 1 ", "backspace removes Image 2 atomically");
    assert_eq!(cargo_len(&app), 1, "deleting inline Image 2 unstages it from cargo");

    send_key(&mut app, Key::Character("z".into()), undo_mods());
    // TextEditor undo step restores atom first (before trailing space step) or whole edit.
    if draft(&mut app) == "Image 1 Image 2" {
        send_key(&mut app, Key::Character("z".into()), undo_mods());
    }
    let restored = draft(&mut app);
    assert!(restored.contains("Image 2"), "undo should restore Image 2 chip: {restored:?}");
    assert_eq!(cargo_len(&app), 2, "undo should re-stage Image 2 in cargo");
    assert_eq!(app.error(), None);
}

#[test]
fn pasted_text_goes_in_and_an_empty_clipboard_adds_nothing() {
    let mut app = session();
    paste(&mut app, Some("words"));
    assert!(app.tree().contains(r#"textbox "Message" ="words""#), "the words went in");
    assert!(!calls(&app).contains("paste_image"), "text never asks for a picture");
    assert!(app.host.run_command("clipboard_empty"));
    paste(&mut app, None);
    assert!(calls(&app).contains("paste_image"));
    assert!(!app.tree().contains("Image 1"), "no picture, no chip");
    assert_eq!(cargo_len(&app), 0);
    assert_eq!(app.error(), None);
}
