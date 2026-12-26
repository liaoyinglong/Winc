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
                    ("width", fixture.get("width").unwrap().clone()),
                    ("inlineHeader", fixture.get("inlineHeader").unwrap().clone()),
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
    let header_rect = |app: &App, key: &str| {
        app.hits
            .plugin_page
            .iter()
            .find(|(_, hit)| hit.doc == doc && hit.id.as_ref() == key)
            .unwrap()
            .0
    };
    let check_header = |app: &App| {
        let toggle = launcher(app);
        let session = header_rect(app, "session-menu");
        if app.panel_inline_header_width().is_some() {
            assert!(
                (session.y - toggle.y).abs() < 1.0,
                "toolbar must share the launcher row"
            );
            for key in ["session-menu", "new", "review-center", "more"] {
                let rect = header_rect(app, key);
                assert!((rect.y - toggle.y).abs() < 1.0);
                assert!(rect.right() <= toggle.x, "overlap with the host launcher");
            }
        } else {
            // Window caption controls may take too much space, e.g. when
            // custom title bars are used on Windows. Never overlap them.
            assert!(
                session.y >= toggle.bottom(),
                "fallback uses the separate header row"
            );
        }
    };
    check_header(&app);
    #[cfg(not(target_os = "windows"))]
    assert!(
        app.panel_inline_header_width().is_some(),
        "normal-width header should fit"
    );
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
    let session = header_rect(&app, "session-menu");
    app.code_fake_sent(id);
    click(
        &mut app,
        (session.x + session.w / 2.0, session.y + session.h / 2.0),
    );
    assert!(
        app.code_fake_sent(id)
            .iter()
            .any(|s| s.contains("session-menu") && s.contains("winc/click"))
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
    // At the minimum panel width, titles can elide but cannot take space
    // away from the fixed attach/stop/send targets.
    app.drag_plugin_panel(280.0);
    render_fixture(&mut app, doc, "chat", "mixed-streaming");
    paint(&mut app);
    let control = |app: &App, key: &str| {
        app.hits
            .plugin_page
            .iter()
            .find(|(_, hit)| hit.doc == doc && hit.id.as_ref() == key)
            .unwrap_or_else(|| panic!("control {key} missing at narrow width"))
            .0
    };
    let narrow_composer = app.page_drop_rect(doc, "attachment-drop").unwrap();
    let narrow_transcript = app.page_drop_rect(doc, "transcript").unwrap();
    assert!(narrow_transcript.h > narrow_composer.h);
    let keys = ["attach", "model-menu", "stop", "send"];
    let rects: Vec<_> = keys.iter().map(|key| control(&app, key)).collect();
    for rect in &rects {
        assert!(
            rect.w >= 24.0 && rect.h >= 24.0,
            "clipped control: {rect:?}"
        );
        assert!(rect.x >= narrow_composer.x && rect.right() <= narrow_composer.right() + 1.0);
        assert!(
            (rect.y - rects[0].y).abs() < 1.0,
            "composer toolbar wrapped"
        );
    }
    assert!(rects.windows(2).all(|pair| pair[0].right() <= pair[1].x));
    let header = ["session-menu", "new", "review-center", "more"];
    let headers: Vec<_> = header.iter().map(|key| control(&app, key)).collect();
    assert!(headers.iter().all(|r| (r.y - headers[0].y).abs() < 1.0));
    assert!(headers.windows(2).all(|pair| pair[0].right() <= pair[1].x));
    check_header(&app);
    // Model a platform with caption controls consuming the trailing header.
    // The actual native host layout decides when the single row cannot fit.
    let saved_controls = app.layout.controls;
    let card = app.layout.plugin_panel;
    app.layout.controls = Rect::new(card.right() - 110.0, card.y, 110.0, winc_theme::TOP_BAR);
    assert!(app.panel_inline_header_width().is_none());
    assert_eq!(app.panel_page_area().y, card.y + winc_theme::TOP_BAR);
    app.layout.controls = saved_controls;
    shoot_if_asked(&mut app, "dune-chat-mixed-narrow");
    if app.panel_inline_header_width().is_some() {
        // In a very short viewport the composer may force outer scrolling.
        // The shared header's buttons still occupy the native launcher row.
        app.frame.renderer = Some(offscreen(&app, (1280.0, 170.0), SCALE));
        app.relayout();
        paint(&mut app);
        app.plugin_page_mut(doc).unwrap().scroll = 10_000.0;
        paint(&mut app);
        assert!(app.plugin_page(doc).unwrap().scroll > 0.0);
        check_header(&app);
        app.frame.renderer = Some(offscreen(&app, SIZE, SCALE));
        app.plugin_page_mut(doc).unwrap().scroll = 0.0;
        app.relayout();
        paint(&mut app);
    }

    // Exercise Winc's real composition event handler (simulated IME events,
    // not a platform-specific OS IME). A render with the retained field ID
    // must not cause Enter to submit the uncommitted candidate.
    let prompt = app.plugin_page(doc).unwrap().inputs[0].id.clone();
    app.focus_page_field(doc, prompt);
    let draft = "Review src/hello.rs: ";
    let field = &mut app.focused_page_field().unwrap().field;
    field.set_text(draft);
    // set_text selects the entire value, just as editing a dialog does.
    // Start composition at the end, like a user appending another word.
    field.set_caret(draft.len(), false);
    app.code_fake_sent(id);
    app.on_ime(winit::event::Ime::Preedit("ni".into(), Some((2, 2))));
    render_fixture(&mut app, doc, "chat", "mixed-streaming");
    paint(&mut app);
    assert_eq!(app.focused_page_field().unwrap().field.text(), draft);
    assert_eq!(app.ime.field_preedit, "ni");
    let enter = winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter);
    assert!(app.page_field_key(&enter, false));
    assert!(
        !app.code_fake_sent(id)
            .iter()
            .any(|s| s.contains("winc/submit"))
    );
    app.on_ime(winit::event::Ime::Commit("你".into()));
    assert_eq!(
        app.focused_page_field().unwrap().field.text(),
        "Review src/hello.rs: 你"
    );
    assert!(app.page_field_key(&enter, false));
    assert_eq!(
        app.code_fake_sent(id)
            .iter()
            .filter(|s| s.contains("winc/submit"))
            .count(),
        1
    );

    app.drag_plugin_panel(420.0);
    app.palette = Arc::clone(&app.appearance.themes.list(true)[0].palette);
    render_fixture(&mut app, doc, "chat", "mixed-streaming");
    paint(&mut app);
    shoot_if_asked(&mut app, "dune-chat-mixed-dark");
    app.palette = Arc::clone(&app.appearance.themes.list(false)[0].palette);
    app.relayout();
    paint(&mut app);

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

#[test]
fn dune_chat_review_center_editor_and_diff() {
    use winc_editor::diff_view::{DiffSide, DiffView};
    let dir = sample_folder("dune-chat-review");
    let root = dir.join("plugins");
    let id = "liaoyinglong.duneagent-chat";
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/duneagent-chat");
    let text = std::fs::read_to_string(source.join("plugin.json")).unwrap();
    manifest(&root, id, &text);
    for file in ["main.mjs", "attachments.mjs", "format.mjs"] {
        std::fs::copy(source.join(file), root.join(id).join(file)).unwrap();
    }
    let plugin = Plugin::parse(&text, winc_version::VERSION).unwrap();
    let mut app = app_with(&dir, false);
    app.config.plugins_enabled = Some(true);
    app.config.plugins_active.insert(id.to_owned(), true);
    app.state.approve_plugin(id, "0.1.0", &plugin.permissions);
    reload_plugins(&mut app, &root);
    app.code_fake_start(id, "node main.mjs");
    app.open_path(&dir.join("short.rs"));
    app.toggle_plugin_panel_page(id, "chat");
    app.relayout();
    paint(&mut app);
    let panel = app.shown_panel_page().unwrap();
    let render = |app: &mut App, name: &str, marks: Vec<Json>| {
        let fixture = Json::parse(
            &std::fs::read_to_string(source.join(format!("fixtures/{name}.json"))).unwrap(),
        )
        .unwrap();
        app.code_message(
            id,
            &notification(
                "winc/render",
                Json::object([
                    ("page", super::text("chat")),
                    ("tab", Json::Number(panel.0 as f64)),
                    ("nodes", fixture.get("nodes").unwrap().clone()),
                    ("width", fixture.get("width").unwrap().clone()),
                    ("inlineHeader", Json::Bool(true)),
                    (
                        "reviewLines",
                        fixture
                            .get("reviewLines")
                            .cloned()
                            .unwrap_or(Json::Bool(false)),
                    ),
                    ("reviewMarks", Json::Array(marks)),
                ]),
            ),
        );
        paint(app);
    };
    let take_event = |app: &mut App| {
        app.code_fake_sent(id)
            .iter()
            .filter_map(|body| Json::parse(body))
            .find(|v| v.get("method").and_then(Json::as_str) == Some("winc/reviewLine"))
            .expect("gutter click sends line review event")
            .get("params")
            .unwrap()
            .clone()
    };
    let hit_line = |app: &App, side, line| {
        let (rect, hit) = app
            .hits
            .review
            .iter()
            .find(|(_, hit)| hit.side == side && hit.line == line)
            .expect("native review hit");
        ((rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), *hit)
    };
    render(&mut app, "review-center", vec![]);
    let (center, editor_hit) = hit_line(&app, None, 1);
    app.code_fake_sent(id);
    app.on_mouse_move(center.0, center.1);
    paint(&mut app);
    assert_eq!(app.pointer.hover, Hover::Review(editor_hit));
    assert!(
        app.code_fake_sent(id)
            .iter()
            .all(|body| !body.contains("winc/reviewLine")),
        "hover never sends code"
    );
    click(&mut app, center);
    let editor_event = take_event(&mut app);
    assert_eq!(
        editor_event.get("side").and_then(Json::as_str),
        Some("editor")
    );
    assert_eq!(
        editor_event.get("line").and_then(Json::as_number),
        Some(2.0)
    );
    assert_eq!(
        editor_event.get("codeSnippet").and_then(Json::as_str),
        Some("    println!(\"hello\");")
    );
    render(&mut app, "review-draft", vec![]);
    shoot_if_asked(&mut app, "dune-chat-review-draft");
    render(&mut app, "review-center", vec![editor_event.clone()]);
    assert!(app.review_marked(editor_hit));
    shoot_if_asked(&mut app, "dune-chat-review-center");

    let language = winc_syntax::detect("short.rs");
    let path = dir.join("short.rs");
    let old = "fn main() {\n    println!(\"Welcome\");\n}\n";
    let new = "fn main() {\n    println!(\"hello\");\n}\n";
    let mut diff = DiffView::new(
        DiffSide::new("Before", old, None, language),
        DiffSide::new("After", new, Some(path), language),
    );
    diff.set_unified(false);
    app.show_compare("short.rs · Agent change", diff);
    app.relayout();
    paint(&mut app);
    let (before, before_hit) = hit_line(&app, Some(0), 1);
    click(&mut app, before);
    let old_event = take_event(&mut app);
    assert_eq!(old_event.get("side").and_then(Json::as_str), Some("before"));
    assert_eq!(
        old_event.get("codeSnippet").and_then(Json::as_str),
        Some("    println!(\"Welcome\");")
    );
    let (after, _) = hit_line(&app, Some(1), 1);
    click(&mut app, after);
    let new_event = take_event(&mut app);
    assert_eq!(new_event.get("side").and_then(Json::as_str), Some("after"));
    assert_eq!(
        new_event.get("codeSnippet").and_then(Json::as_str),
        Some("    println!(\"hello\");")
    );
    render(
        &mut app,
        "review-center",
        vec![editor_event.clone(), old_event.clone(), new_event],
    );
    assert!(app.review_marked(before_hit));
    app.on_mouse_move(before.0, before.1);
    shoot_if_asked(&mut app, "dune-chat-review-diff");

    // A user click on the panel grants one reveal; the target is exactly the
    // captured document/revision, not a stale working-copy line.
    app.code_interacted(id);
    app.code_message(
        id,
        &request(
            super::text("reveal-review"),
            "winc/revealReviewLine",
            editor_event.clone(),
        ),
    );
    assert_eq!(app.editor.active().unwrap().id, editor_hit.document);
    let replies = app.code_fake_sent(id);
    assert!(
        replies
            .iter()
            .any(|r| r.contains("reveal-review") && r.contains("\"result\":null")),
        "{replies:?}"
    );

    // A revision change must not reveal the previous line as if current.
    app.editor.active_mut().unwrap().revision += 1;
    app.set_focus(Focus::PanelPage);
    app.code_interacted(id);
    app.code_message(
        id,
        &request(
            super::text("stale-review"),
            "winc/revealReviewLine",
            editor_event,
        ),
    );
    assert!(
        app.code_fake_sent(id)
            .iter()
            .any(|r| r.contains("stale-review") && r.contains("\"error\""))
    );
    render(&mut app, "panel", vec![]);
    assert!(
        app.hits.review.is_empty(),
        "normal Chat leaves the regular gutter untouched"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
