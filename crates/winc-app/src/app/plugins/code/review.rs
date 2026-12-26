//! A visible panel may opt into line review. Only an explicit gutter click
//! delivers the bounded line snapshot to that panel; hover never reads or sends
//! file contents. The document/revision/side are checked again at click time.

use super::*;
use winc_editor::{Document, diff_view::DiffView};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReviewLine {
    pub document: DocumentId,
    pub revision: u64,
    /// None is a regular editor; 0/1 is the old/new side of a diff.
    pub side: Option<usize>,
    pub side_revision: u64,
    pub line: usize,
}

impl ReviewLine {
    pub(crate) fn editor(doc: &Document, line: usize) -> Self {
        Self {
            document: doc.id,
            revision: doc.revision,
            side: None,
            side_revision: 0,
            line,
        }
    }
    pub(crate) fn diff(doc: &Document, view: &DiffView, side: usize, line: usize) -> Self {
        Self {
            document: doc.id,
            revision: doc.revision,
            side: Some(side),
            side_revision: view.side(side).revision(),
            line,
        }
    }
    pub(super) fn read(value: &Json) -> Option<Self> {
        let n = |key| {
            let Json::Number(n) = *value.get(key)? else {
                return None;
            };
            ((0.0..=messages::MAX_INTEGER).contains(&n) && n.fract() == 0.0).then_some(n as u64)
        };
        let side = match value.get("side")?.as_str()? {
            "editor" => None,
            "before" => Some(0),
            "after" => Some(1),
            _ => return None,
        };
        Some(Self {
            document: DocumentId(n("document")?),
            revision: n("revision")?,
            side,
            side_revision: n("sideRevision")?,
            line: usize::try_from(n("line")?.checked_sub(1)?).ok()?,
        })
    }
}

impl App {
    fn review_page(&self) -> Option<(&super::super::pages::PluginPage, &PageTree)> {
        let page = self.plugin_page(self.shown_panel_page()?)?;
        let PageState::Ready(tree) = &page.state else {
            return None;
        };
        (tree.review_lines && !page.detached() && self.line_numbers_shown()).then_some((page, tree))
    }

    pub(crate) fn review_marked(&self, line: ReviewLine) -> bool {
        self.review_page()
            .is_some_and(|(_, tree)| tree.review_marks.contains(&line))
    }

    /// A review panel only receives local project files, or its own textual
    /// comparison. Never treat an arbitrary diff title as a filesystem path.
    pub(crate) fn review_editor_enabled(&self, doc: &Document) -> bool {
        self.review_page().is_some_and(|(page, _)| {
            editor::text_document(doc)
                && doc
                    .path
                    .as_deref()
                    .is_some_and(|p| self.review_path(&page.plugin, p))
        })
    }

    fn review_path(&self, plugin: &str, path: &Path) -> bool {
        !winc_backend::is_remote(path)
            && path.is_absolute()
            && self
                .editor
                .root()
                .is_some_and(|root| scope::inside(path, root))
            && self
                .code_file_root(plugin)
                .is_ok_and(|root| root.is_none_or(|root| scope::inside(path, &root)))
    }

    fn review_diff_path<'a>(&self, view: &'a DiffView, side: usize) -> Option<&'a Path> {
        view.side(side).path.as_deref().or_else(|| view.file_path())
    }

    fn review_diff_allowed(
        &self,
        plugin: &str,
        doc: &Document,
        view: &DiffView,
        side: usize,
    ) -> bool {
        !view.side(side).missing
            && view.image.is_none()
            && (self
                .review_diff_path(view, side)
                .is_some_and(|p| self.review_path(plugin, p))
                || self
                    .plugins
                    .as_ref()
                    .and_then(|p| p.code.running.get(plugin))
                    .is_some_and(|p| p.diffs.owns(doc)))
    }

    pub(crate) fn review_diff_enabled(&self, doc: &Document, view: &DiffView, side: usize) -> bool {
        self.review_page()
            .is_some_and(|(page, _)| self.review_diff_allowed(&page.plugin, doc, view, side))
    }

    pub(super) fn reveal_review_line(
        &mut self,
        plugin: &str,
        line: ReviewLine,
        received: Instant,
    ) -> Result<Json, editor::Failure> {
        let denied = || editor::Failure::Denied;
        let changed = || editor::Failure::Changed;
        let page = self
            .page_with_keyboard()
            .and_then(|doc| self.plugin_page(doc))
            .or_else(|| self.review_page().map(|(page, _)| page))
            .ok_or_else(denied)?;
        let PageState::Ready(tree) = &page.state else {
            return Err(denied());
        };
        if page.plugin != plugin
            || page.detached()
            || !tree.review_lines
            || !tree.review_marks.contains(&line)
        {
            return Err(denied());
        }
        let index = self.editor.index_of(line.document).ok_or_else(changed)?;
        let doc = &self.editor.documents[index];
        if doc.revision != line.revision {
            return Err(changed());
        }
        match line.side {
            None if editor::text_document(doc)
                && doc
                    .path
                    .as_deref()
                    .is_some_and(|p| self.review_path(plugin, p))
                && line.line < doc.text().line_count() => {}
            Some(side @ 0..=1) => {
                let view = doc.diff.as_deref().ok_or_else(changed)?;
                if !self.review_diff_allowed(plugin, doc, view, side)
                    || view.side(side).revision() != line.side_revision
                    || line.line >= view.side(side).text.len_lines()
                {
                    return Err(changed());
                }
            }
            _ => return Err(changed()),
        }
        if !self.code_allowed(plugin, "winc/revealReviewLine", received) {
            return Err(editor::Failure::NoInteraction);
        }
        self.activate_tab(index);
        if let Some(side) = line.side {
            self.diff_select(side, (line.line, 0), 0);
            self.diff_reveal(side, line.line);
        } else {
            self.jump_to(line.line, 0, 0);
        }
        Ok(Json::Null)
    }

    pub(in crate::app) fn click_review_line(&mut self, line: ReviewLine) {
        let Some((page, _)) = self.review_page() else {
            return;
        };
        let Some(doc) = self
            .editor
            .active()
            .filter(|doc| doc.id == line.document && doc.revision == line.revision)
        else {
            return;
        };
        let plugin = page.plugin.clone();
        let path;
        let snippet;
        let side;
        match line.side {
            None if self.review_editor_enabled(doc) && line.line < doc.text().line_count() => {
                path = doc
                    .path
                    .as_deref()
                    .and_then(Path::to_str)
                    .map(str::to_owned);
                let start = doc.text().line_start(line.line);
                let end = start + doc.text().line_len(line.line).min(2000);
                snippet = doc.text().substring(start, end);
                side = "editor";
            }
            Some(at @ 0..=1) => {
                let Some(view) = doc.diff.as_deref() else {
                    return;
                };
                if !self.review_diff_enabled(doc, view, at)
                    || view.side(at).revision() != line.side_revision
                {
                    return;
                }
                let text = &view.side(at).text;
                if line.line >= text.len_lines() {
                    return;
                }
                path = self
                    .review_diff_path(view, at)
                    .filter(|p| self.review_path(&plugin, p))
                    .and_then(Path::to_str)
                    .map(str::to_owned);
                snippet = text
                    .line(line.line)
                    .chars()
                    .take(2000)
                    .collect::<String>()
                    .trim_end_matches(['\r', '\n'])
                    .to_owned();
                side = if at == 0 { "before" } else { "after" };
            }
            _ => return,
        }
        let params = Json::object([
            ("page", Json::String(page.page.clone())),
            ("tab", Json::Number(page.doc.0 as f64)),
            ("document", Json::Number(line.document.0 as f64)),
            ("revision", Json::Number(line.revision as f64)),
            ("sideRevision", Json::Number(line.side_revision as f64)),
            ("side", Json::String(side.into())),
            ("line", Json::Number((line.line + 1) as f64)),
            ("path", path.map_or(Json::Null, Json::String)),
            ("codeSnippet", Json::String(snippet)),
        ]);
        let panel = page.doc;
        self.set_focus(Focus::PanelPage);
        self.page_interaction(Some(panel));
        self.code_interacted(&plugin);
        self.code_send(&plugin, "winc/reviewLine", params);
        self.request_redraw();
    }
}
