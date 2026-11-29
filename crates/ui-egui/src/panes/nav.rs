use super::{Counters, Document, LevelSuffix, NumFormat, Path, Pos, StoryRef, Stroke, Tokens, Ui, WordApp, json, regular, semibold, vec2};

/// Draws the Navigation pane: search box and tabs, page list, find results and heading outline.
pub(super) fn nav(app: &mut WordApp, ui: &mut Ui) {
    let qid = app.window_id("nav_query");
    let mut q = ui.data(|d| d.get_temp::<String>(qid)).unwrap_or_default();
    // Ctrl+F with text selected searches for it, as Word does (a selection within one line).
    let focus = std::mem::take(&mut app.nav_search_focus);
    let picked = focus.then(|| app.session.selected_text()).filter(|t| !t.is_empty() && !t.contains(['\n', '\r']) && t.chars().count() <= 255);
    if let Some(t) = &picked {
        q = t.clone();
    }
    let mut out = egui::TextEdit::singleline(&mut q).hint_text(tl!("Search document")).desired_width(f32::INFINITY).show(ui);
    let r = out.response.clone();
    if focus {
        // Focused with its text selected, so typing replaces it.
        r.request_focus();
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(q.chars().count()));
        out.state.cursor.set_char_range(Some(all));
        out.state.store(ui.ctx(), r.id);
    }
    if r.changed() || picked.is_some() {
        app.ui.nav_tab = "results".into();
        ui.data_mut(|d| d.insert_temp(qid, q.clone()));
        if !q.is_empty() {
            let _ = app.session.run("edit.find", &json!({"text": q}));
        } else {
            app.session.find.results.clear();
        }
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for (k, l) in [("headings", "Headings"), ("pages", "Pages"), ("results", "Results")] {
            if ui.selectable_label(app.ui.nav_tab == k, tl!(l)).clicked() {
                app.ui.nav_tab = k.into();
            }
        }
    });
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| match app.ui.nav_tab.as_str() {
        "pages" => {
            let l = app.session.layout();
            for (i, p) in l.pages.iter().enumerate() {
                let label = crate::i18n::fmt(tl!("Page {page}"), &[("page", &p.number.to_string())]);
                if ui.selectable_label(app.session.page_hint == i, label).clicked() {
                    let _ = app.run("edit.goto", json!({"page": i + 1}));
                }
            }
        }
        "results" => {
            let results = app.session.find.results.clone();
            ui.label(egui::RichText::new(format!("{} results", results.len())).small().weak());
            for (a, b) in results.iter().take(500) {
                let Some(p) = app.session.doc.para_at(a) else { continue };
                let from = p.clamp(a.off.saturating_sub(30));
                let to = p.clamp((b.off + 40).min(p.len()));
                let pre = p.text.get(from..a.off).unwrap_or("");
                let hit = p.text.get(a.off..b.off).unwrap_or("");
                let post = p.text.get(b.off..to).unwrap_or("");
                let mut job = egui::text::LayoutJob::default();
                let fmt = |c| egui::TextFormat { font_id: regular(12.0), color: c, ..Default::default() };
                job.append(pre, 0.0, fmt(ui.visuals().text_color()));
                // The match is marked the way Find marks it on the page, per theme (#656).
                let mark = Tokens::get(ui.ctx()).find_highlight;
                job.append(hit, 0.0, egui::TextFormat { font_id: semibold(12.0), background: mark, color: ui.visuals().text_color(), ..Default::default() });
                job.append(post, 0.0, fmt(ui.visuals().text_color()));
                job.wrap.max_width = ui.available_width();
                if ui.add(egui::Button::new(job).frame(false)).clicked() {
                    let _ = app.run("select.range", json!({"anchor": a, "focus": b}));
                }
                ui.separator();
            }
        }
        _ => {
            let items = nav_headings(&app.session.doc);
            let current = nav_current(&items, &app.session.sel);
            if items.is_empty() {
                ui.label(egui::RichText::new(tl!("Create an interactive outline of your document.\n\nIt's a great way to keep track of where you are or quickly move your content around.\n\nTo get started, go to the Home tab and apply Heading styles to the headings in your document.")).weak());
            }
            // A heading has children when the next heading is a deeper level (#1997).
            let has_children: Vec<bool> = items.iter().enumerate().map(|(i, (_, lv, _))| items.get(i + 1).is_some_and(|n| n.1 > *lv)).collect();
            let collapsed_flags: Vec<bool> = items.iter().enumerate().map(|(i, (p, _, _))| has_children[i] && app.ui.nav_collapsed.contains(p)).collect();
            let levels: Vec<u8> = items.iter().map(|(_, lv, _)| *lv).collect();
            let visible = visible_headings(&levels, &collapsed_flags);
            // A section can be dragged onto another heading to move it there (issue #1199).
            let mut rows: Vec<(Path, u8, egui::Rect)> = Vec::new();
            let mut edits: Vec<(&'static str, Path)> = Vec::new();
            for (i, (path, lv, txt)) in items.iter().enumerate() {
                if !visible[i] {
                    continue;
                }
                let collapsed = collapsed_flags[i];
                let (toggle, r) = nav_heading(ui, *lv, txt, current == Some(i), has_children[i].then_some(collapsed));
                rows.push((path.clone(), *lv, r.rect));
                if toggle {
                    if !app.ui.nav_collapsed.remove(path) {
                        app.ui.nav_collapsed.insert(path.clone());
                    }
                } else if r.clicked() && !r.dragged() {
                    let _ = app.run("caret.set", json!({"pos": Pos { story: StoryRef::Body, path: path.clone(), off: 0 }}));
                    // Align the chosen heading's page immediately against this pane, rather
                    // than the indeterminate minimum movement from scroll_to_rect.
                    app.canvas.nav_to_caret = true;
                    app.canvas.scroll_to_caret = false;
                    app.canvas.want_focus = true;
                }
                // Right-click: the same outline edits Word's Outlining tab offers, on this heading.
                r.context_menu(|ui| {
                    if ui.button(tl!("Select Section")).clicked() {
                        edits.push(("nav.select", path.clone()));
                        ui.close();
                    }
                    if ui.button(tl!("Copy Section")).clicked() {
                        edits.push(("nav.copy", path.clone()));
                        ui.close();
                    }
                    if ui.button(tl!("Cut Section")).clicked() {
                        edits.push(("nav.cut", path.clone()));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(tl!("Promote")).clicked() {
                        edits.push(("nav.promote", path.clone()));
                        ui.close();
                    }
                    if ui.button(tl!("Demote")).clicked() {
                        edits.push(("nav.demote", path.clone()));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(tl!("Delete Section")).clicked() {
                        edits.push(("nav.remove", path.clone()));
                        ui.close();
                    }
                });
                if r.drag_started() {
                    app.ui.nav_drag = Some(path.0.clone());
                }
            }
            // Draw the landing line and drop the section when the pointer is released here.
            let viewport = ui.clip_rect();
            let pointer = ui.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos()));
            let landing = app.ui.nav_drag.as_ref().and(pointer).and_then(|p| outline_landing(&rows, viewport, p));
            if let Some((_, y)) = &landing
                && let (Some(first), Some(last)) = (rows.first(), rows.last())
            {
                ui.painter().hline(first.2.min.x..=last.2.max.x, *y, Stroke::new(2.0, Tokens::get(ui.ctx()).accent));
            }
            let dropped = ui.input(|i| i.pointer.any_released());
            if dropped {
                if let (Some(from), Some((at, _))) = (app.ui.nav_drag.take(), landing) {
                    let _ = app.run("nav.move", json!({"path": from, "before": at}));
                }
            }
            apply_nav_edits(app, edits);
        }
    });
}

/// Run the commands queued by the heading context menu. The menu takes focus away from the
/// document canvas; after a section edit (especially Select Section) the keyboard must come back
/// to the canvas so Command+C copies the selection (V1.12 bug).
fn apply_nav_edits(app: &mut WordApp, edits: Vec<(&'static str, Path)>) {
    for (cmd, path) in edits {
        let _ = app.run(cmd, json!({"path": path.0}));
        app.canvas.want_focus = true;
    }
}

/// The heading the Navigation pane marks as current. A range selection begins in the section the
/// user is working in; using its focus would mark the *next* section when a whole section was
/// selected up to the next heading's start (V1.4 bug).
fn nav_current(items: &[(Path, u8, String)], sel: &wordcraft_engine::Selection) -> Option<usize> {
    let start = sel.ordered().0;
    items.iter().rposition(|(path, ..)| *path <= start.path)
}

/// Where a section dropped at `pos` lands: the heading it goes in front of, and the line to draw.
/// `None` (the end of the container) is a `null` before-parameter for `nav.move`.
fn outline_landing(rows: &[(Path, u8, egui::Rect)], viewport: egui::Rect, pos: egui::Pos2) -> Option<(serde_json::Value, f32)> {
    if !viewport.contains(pos) || rows.is_empty() {
        return None;
    }
    let (top, bottom) = (rows.first()?.2, rows.last()?.2);
    if pos.y < top.min.y {
        return Some((json!(rows[0].0.0), top.min.y));
    }
    if pos.y > bottom.max.y {
        return Some((serde_json::Value::Null, bottom.max.y));
    }
    let (i, (_, _, rect)) = rows.iter().enumerate().find(|(_, (_, _, r))| r.contains(pos))?;
    if pos.y <= rect.center().y {
        return Some((json!(rows[i].0.0), rect.min.y));
    }
    // Past this heading's section: the next heading at the same or a shallower level.
    let level = rows[i].1;
    let next = rows.iter().enumerate().skip(i + 1).find(|(_, (_, l, _))| *l <= level);
    match next {
        Some((j, (p, _, _))) => Some((json!(p.0), rows[j].2.min.y)),
        None => Some((serde_json::Value::Null, bottom.max.y)),
    }
}

/// Which headings the pane shows: those under a collapsed heading (every following heading
/// of a deeper level) are hidden (#1997).
pub(super) fn visible_headings(levels: &[u8], collapsed: &[bool]) -> Vec<bool> {
    let mut hide_below: Option<u8> = None;
    levels
        .iter()
        .zip(collapsed)
        .map(|(&lv, &c)| {
            if hide_below.is_some_and(|h| lv > h) {
                return false;
            }
            hide_below = c.then_some(lv);
            true
        })
        .collect()
}

/// The body's headings (paragraphs with an outline level) in document order, as (path, level,
/// text). A numbered heading starts with the number it shows (`2.1 Method`), as in Word. A
/// heading whose text is empty still appears when its automatic number is visible.
pub(super) fn nav_headings(doc: &Document) -> Vec<(Path, u8, String)> {
    // Every numbered paragraph advances the list counters, headings or not.
    let mut counters = Counters::default();
    let mut items = Vec::new();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        let rp = doc.styles.resolve_para(&p.props);
        let number = p
            .props
            .numbering
            .or(rp.numbering)
            .filter(|n| n.num != 0)
            .and_then(|n| counters.next_label(&doc.numbering, n.num, n.level))
            .filter(|(label, def)| !label.is_empty() && !matches!(def.format, NumFormat::Bullet | NumFormat::None));
        if let Some(lv) = rp.outline_level {
            if rp.style.starts_with("TOC") {
                continue;
            }
            let txt = p.plain_text().trim().to_string();
            // Word still lists a heading that has no words but does have a visible automatic
            // number. Only an empty heading with nothing to show is left out.
            if txt.is_empty() && number.is_none() {
                continue;
            }
            let txt = match number {
                Some((label, _)) if txt.is_empty() => label,
                Some((label, def)) if def.suffix == LevelSuffix::Nothing => format!("{label}{txt}"),
                Some((label, _)) => format!("{label} {txt}"),
                None => txt,
            };
            items.push((path, lv, txt));
        }
    }
    items
}

/// Constrain each heading to the available pane width so long document text cannot
/// enlarge the panel. A heading too long for the width wraps onto further lines — a word
/// wider than the pane is broken too — and the row grows with it, so the label reads whole
/// instead of ending in an ellipsis (#3015).
pub(super) fn nav_heading(ui: &mut Ui, level: u8, text: &str, selected: bool, collapsed: Option<bool>) -> (bool, egui::Response) {
    ui.horizontal(|ui| {
        ui.add_space(level as f32 * 14.0);
        // The triangle is drawn in code; headings without children keep an empty slot so text aligns.
        let mut toggled = false;
        let (rect, tri) = ui.allocate_exact_size(vec2(14.0, ui.spacing().interact_size.y), egui::Sense::click());
        if let Some(c) = collapsed {
            let ctr = rect.center();
            let col = ui.visuals().text_color();
            let pts = if c {
                vec![ctr + vec2(-2.5, -4.0), ctr + vec2(-2.5, 4.0), ctr + vec2(3.0, 0.0)]
            } else {
                vec![ctr + vec2(-4.0, -2.5), ctr + vec2(4.0, -2.5), ctr + vec2(0.0, 3.0)]
            };
            ui.painter().add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
            toggled = tri.clicked();
        }
        let label = egui::RichText::new(text).font(if level == 0 { semibold(12.5) } else { regular(12.5) });
        let width = ui.available_width();
        let r = ui.add(
            // The trailing grow atom takes the spare width, so the text starts flush left
            // under its parent instead of centred, as in Word (#1199). A minimum height
            // keeps short headings on one row; a wrapped one becomes as tall as it needs.
            egui::Button::selectable(selected, (label, egui::Atom::grow())).wrap().sense(egui::Sense::click_and_drag()).min_size(vec2(width, ui.spacing().interact_size.y)),
        );
        (toggled, r)
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::{apply_nav_edits, nav_current, nav_headings};
    use crate::{Services, WordApp};
    use serde_json::json;
    use wordcraft_doc::{Document, Path, Pos};
    use wordcraft_engine::{Selection, Session};

    fn items() -> Vec<(Path, u8, String)> {
        vec![
            (Path::top(0), 1, "One".into()),
            (Path::top(4), 1, "Two".into()),
        ]
    }

    #[test]
    fn a_nav_context_menu_edit_returns_focus_to_the_canvas() {
        // The context menu lives in the Navigation pane. Without handing focus back, the
        // platform Copy event never reaches the canvas, so Command+C cannot copy the selection.
        let mut app = WordApp::new(Session::new(Document::new()), Services::default());
        app.canvas.focused = false;
        app.canvas.want_focus = false;
        apply_nav_edits(&mut app, vec![("nav.select", Path::top(0))]);
        assert!(app.canvas.want_focus, "Select Section must put the keyboard back in the document");
    }

    #[test]
    fn a_whole_section_selection_stays_on_its_heading() {
        // V1.4 bug: nav.select ended at the next heading's start, so the pane highlighted "Two".
        let sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(4, 0) };
        assert_eq!(nav_current(&items(), &sel), Some(0));
    }

    #[test]
    fn a_caret_still_follows_its_heading() {
        let sel = Selection::caret(Pos::body(4, 0));
        assert_eq!(nav_current(&items(), &sel), Some(1));
    }

    fn numbered_session(text: &str, numbered: bool) -> Session {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": text})).unwrap();
        s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        if numbered {
            s.run("para.numbering", &json!({"kind": "outline"})).unwrap();
        }
        s
    }

    #[test]
    fn a_numbered_heading_with_no_text_appears_in_the_navigation_pane() {
        // The paragraph looks empty in the document, but Word still shows its automatic number
        // in the Navigation pane. Hiding it made the outline tree jump over a real heading.
        let s = numbered_session("\nAfter", true);
        let items = nav_headings(&s.doc);
        assert_eq!(items.len(), 1, "the empty numbered heading must still be listed: {items:?}");
        assert_eq!(items[0].0, Path::top(0));
        assert_eq!(items[0].1, 0);
        assert!(!items[0].2.trim().is_empty(), "the list label should be shown");
        assert!(!items[0].2.contains("After"));
    }

    #[test]
    fn an_empty_heading_without_a_number_is_still_hidden() {
        let s = numbered_session("\nAfter", false);
        assert!(nav_headings(&s.doc).is_empty(), "an empty unnumbered heading has nothing to show");
    }
}
