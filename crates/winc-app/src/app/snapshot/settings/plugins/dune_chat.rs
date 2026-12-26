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
    for file in ["main.mjs", "attachments.mjs", "format.mjs"] {
        std::fs::copy(source.join(file), root.join(id).join(file)).unwrap();
    }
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
    let render_fixture = |app: &mut App, doc: winc_editor::DocumentId, page: &str, name: &str| {
        let fixture = Json::parse(
            &std::fs::read_to_string(source.join(format!("fixtures/{name}.json"))).unwrap(),
        )
        .unwrap();
        for asset in fixture.get("assets").unwrap().as_array().unwrap() {
            app.code_message(id, &notification("winc/putImage", asset.clone()));
        }
        app.code_message(
            id,
            &notification(
                "winc/render",
                Json::object([
                    ("page", super::text(page)),
                    ("tab", Json::Number(doc.0 as f64)),
                    ("nodes", fixture.get("nodes").unwrap().clone()),
                    ("width", super::text("wide")),
                ]),
            ),
        );
        // Native page images decode asynchronously. Wait for actual preview pixels,
        // rather than capturing the first-frame placeholder.
        for asset in fixture.get("assets").unwrap().as_array().unwrap() {
            let key = asset.get("key").unwrap().as_str().unwrap();
            assert!(
                app.page_asset(doc, key).is_some(),
                "fixture attachment asset"
            );
        }
        if !fixture
            .get("assets")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
        {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                paint(app);
                app.poll_page_images();
                if app.page_image_slots().is_some_and(|slots| slots.values().any(|slot| {
                    matches!(slot, winc_typeset::ImageSlot::Ready { pixels, .. } if !pixels.is_empty())
                })) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "native attachment preview pixels"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    };
    render_fixture(&mut app, doc, "chat", "panel");
    assert!(matches!(
        app.plugin_page(doc).unwrap().state,
        PageState::Ready(_)
    ));
    assert!(app.layout.plugin_panel.w > 0.0 && app.layout.editor.w > 0.0);
    paint(&mut app);
    shoot_if_asked(&mut app, "dune-chat-open");
    let transcript = app
        .page_drop_rect(doc, "transcript")
        .expect("conversation drop target");
    let composer = app
        .page_drop_rect(doc, "attachment-drop")
        .expect("composer drop target");
    assert!(
        transcript.h > app.layout.plugin_panel.h * 0.55,
        "chat must dominate the panel: {transcript:?}, composer {composer:?}, panel {:?}",
        app.layout.plugin_panel
    );
    assert!(
        transcript.y + transcript.h <= composer.y + 1.0,
        "composer must be below chat"
    );
    assert!(
        app.hits
            .plugin_page
            .iter()
            .any(|(_, hit)| hit.doc == doc && hit.id.as_ref() == "send"),
        "send control visible"
    );
    let model_button = app
        .hits
        .plugin_page
        .iter()
        .position(|(_, hit)| hit.doc == doc && hit.id.as_ref() == "model-menu")
        .expect("compact model and agent picker");
    let model_rect = app.hits.plugin_page[model_button].0;
    click(
        &mut app,
        (
            model_rect.x + model_rect.w / 2.0,
            model_rect.y + model_rect.h / 2.0,
        ),
    );
    // The real JS component's picker parameters are generated with the fixture.
    let picker =
        Json::parse(&std::fs::read_to_string(source.join("fixtures/model-menu.json")).unwrap())
            .unwrap();
    app.code_message(
        id,
        &request(super::text("model-picker"), "winc/showPick", picker),
    );
    assert!(app.overlays.picker.open && app.overlays.picker.plugin().is_some());
    shoot_if_asked(&mut app, "dune-chat-model-menu");
    app.picker_accept();
    assert!(!app.overlays.picker.open);
    render_fixture(&mut app, doc, "chat", "details");
    shoot_if_asked(&mut app, "dune-chat-details");
    render_fixture(&mut app, doc, "chat", "streaming");
    paint(&mut app);
    assert!(
        app.hits
            .plugin_page
            .iter()
            .any(|(_, hit)| hit.doc == doc && hit.id.as_ref() == "stop"),
        "stop control visible while streaming"
    );
    let button_rect = |key| {
        app.hits
            .plugin_page
            .iter()
            .find(|(_, hit)| hit.doc == doc && hit.id.as_ref() == key)
            .unwrap()
            .0
    };
    assert!(
        (button_rect("stop").y - button_rect("send").y).abs() < 1.0,
        "streaming controls should stay on one line"
    );
    shoot_if_asked(&mut app, "dune-chat-streaming");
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
    // A separate editor Chat tab can be opened only by a fresh user gesture.
    app.code_interacted(id);
    app.code_message(
        id,
        &notification(
            "winc/openPage",
            Json::object([("page", super::text("chat-tab"))]),
        ),
    );
    let tab = app.editor.active().unwrap().id;
    assert_eq!(app.plugin_page(tab).unwrap().page, "chat-tab");
    render_fixture(&mut app, tab, "chat-tab", "editor-tab");
    shoot_if_asked(&mut app, "dune-chat-editor-tab");
    delete_for_test(&dir).unwrap();
}
