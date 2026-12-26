//! Dune Chat uses the native plugin page renderer, not a webview.
use super::*;
use crate::app::plugins::pages::PageState;
use winc_config::plugin::{ButtonLocation, Plugin};

#[test]
fn dune_chat_launcher_and_native_right_panel() {
    let dir = sample_folder("dune-chat-panel");
    let root = dir.join("plugins");
    let id = "liaoyinglong.duneagent-chat";
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/duneagent-chat");
    let text = std::fs::read_to_string(source.join("plugin.json")).unwrap();
    manifest(&root, id, &text);
    std::fs::copy(source.join("main.mjs"), root.join(id).join("main.mjs")).unwrap();
    let plugin = Plugin::parse(&text, winc_version::VERSION).unwrap();
    assert!(
        plugin.problems.is_empty(),
        "Chat manifest: {:?}",
        plugin.problems
    );
    let mut app = app_with(&dir, false);
    app.config.plugins_enabled = Some(true);
    app.config.plugins_active.insert(id.to_owned(), true);
    app.state.approve_plugin(id, "0.1.0", &plugin.permissions);
    reload_plugins(&mut app, &root);
    app.code_fake_start(id, "node main.mjs");
    app.relayout();
    let launcher = app.visible_plugin_buttons(ButtonLocation::TabBar);
    assert!(
        launcher.iter().any(|button| button.title == "Chat"),
        "Chat launcher should be available without a document"
    );
    app.open_path(&dir.join("short.rs"));
    app.relayout();
    shoot_if_asked(&mut app, "dune-chat-closed");
    let launcher = |app: &App| {
        let index = app
            .visible_plugin_buttons(ButtonLocation::TabBar)
            .iter()
            .find(|button| button.title == "Chat")
            .unwrap()
            .index;
        app.plugin_button_rects(ButtonLocation::TabBar)
            .iter()
            .find(|(_, at)| *at == index)
            .unwrap()
            .0
    };
    let closed = launcher(&app);
    click(
        &mut app,
        (closed.x + closed.w / 2.0, closed.y + closed.h / 2.0),
    );
    app.relayout();
    paint(&mut app);
    let doc = app.shown_panel_page().expect("native right panel");
    let fixture =
        Json::parse(&std::fs::read_to_string(source.join("fixtures/panel.json")).unwrap()).unwrap();
    app.code_message(
        id,
        &notification(
            "winc/render",
            Json::object([
                ("page", super::text("chat")),
                ("tab", Json::Number(doc.0 as f64)),
                ("nodes", fixture),
            ]),
        ),
    );
    assert!(matches!(
        app.plugin_page(doc).unwrap().state,
        PageState::Ready(_)
    ));
    assert!(app.layout.plugin_panel.w > 0.0 && app.layout.editor.w > 0.0);
    shoot_if_asked(&mut app, "dune-chat-open");
    let open = launcher(&app);
    assert!(
        app.layout
            .plugin_panel
            .contains(open.x + open.w / 2.0, open.y + open.h / 2.0)
    );
    assert!(
        (open.right() - closed.right()).abs() < 20.0,
        "launcher must stay near window trailing edge"
    );
    click(&mut app, (open.x + open.w / 2.0, open.y + open.h / 2.0));
    app.relayout();
    paint(&mut app);
    assert!(app.shown_panel_page().is_none());
    delete_for_test(&dir).unwrap();
}
